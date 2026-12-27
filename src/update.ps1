$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = $env:CH_UPDATE_ROOT
$stage = $env:CH_UPDATE_STAGE
$repo = 'Quyen0305/ChatHub'
$prefix = 'ChatHub-Portable-Windows-x64-'
$required = @('ChatHub.exe','bin\node.exe','bin\messenger-browser.exe','bin\chathub-zcall.exe','workers\zalo\worker.mjs')

function Get-BuildNumber([string]$name) {
    if ($name -cnotmatch '^(0|[1-9][0-9]{0,5})(\.(0|[1-9][0-9]{0,5})){2}\z') { exit 4 }
    return [version]$name
}

function Expand-VerifiedPackage($file,$digest,$destination) {
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $stream = [IO.File]::OpenRead($file)
    try {
        if ($stream.Length -gt 512MB -or $digest -notmatch '^[a-f0-9]{64}$' -or
            (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash -ne $digest) { throw 'Hash mismatch' }
        $stream.Position = 0
        $zip = [IO.Compression.ZipArchive]::new($stream,[IO.Compression.ZipArchiveMode]::Read)
        $total = 0L
        if ($zip.Entries.Count -gt 20000) { throw 'Invalid archive' }
        foreach ($entry in $zip.Entries) {
            $total += $entry.Length
            $name = $entry.FullName
            if ($total -gt 1GB -or !$name.StartsWith('ChatHub/') -or $name -match '[:\\]|//|[. ]/|[. ]$') { throw 'Invalid entry' }
            if (!$entry.Name) { continue }
            $target = [IO.Path]::GetFullPath([IO.Path]::Combine($destination, $name))
            if (!$target.StartsWith(($destination + '\ChatHub\'),[StringComparison]::OrdinalIgnoreCase)) { throw 'Invalid path' }
            [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($target))
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry,$target)
        }
        foreach ($part in $required) {
            if (![IO.File]::Exists([IO.Path]::Combine($destination,'ChatHub',$part))) { throw 'Incomplete archive' }
        }
    } finally {
        if ($zip) { $zip.Dispose() }
        $stream.Dispose()
    }
}

function Install-ChatHub($source,$target,$backup) {
    [void][IO.Directory]::CreateDirectory($backup)
    $moved = @()
    $saved = @()
    try {
        foreach ($part in @('bin','workers\zalo','ChatHub.exe')) {
            $old = Join-Path $target $part
            $copy = Join-Path $backup $part
            [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($copy))
            Move-Item -LiteralPath $old -Destination $copy
            $saved = @($part) + $saved
            Move-Item -LiteralPath (Join-Path $source $part) -Destination $old
            $moved = @($part) + $moved
        }
        Start-Process -FilePath (Join-Path $target 'ChatHub.exe') -WorkingDirectory $target
    } catch {
        foreach ($part in $moved) { Move-Item -LiteralPath (Join-Path $target $part) -Destination (Join-Path $source $part) }
        foreach ($part in $saved) { Move-Item -LiteralPath (Join-Path $backup $part) -Destination (Join-Path $target $part) }
        throw
    }
}

if ($env:CH_UPDATE_ACTION -eq 'restart') {
    $source = Join-Path $stage 'ChatHub'
    try {
        if ([IO.Path]::GetDirectoryName($stage) -ne $root -or [IO.Path]::GetFileName($stage) -notmatch '^\.chathub-update-[a-f0-9]{24}$') { throw 'Invalid stage' }
        $parent = Get-Process -Id ([int]$env:CH_UPDATE_PID) -ErrorAction SilentlyContinue
        if ($parent -and !$parent.WaitForExit(45000)) { throw 'ChatHub is busy' }
        if ($env:CH_UPDATE_DEV -eq '1') {
            [void][IO.Directory]::CreateDirectory((Join-Path $root 'target'))
            $target = Join-Path $root ('target\ChatHub-Portable-' + $env:CH_UPDATE_VERSION)
            if (Test-Path -LiteralPath $target) { throw 'Destination exists' }
            Move-Item -LiteralPath $source -Destination $target
            Start-Process -FilePath (Join-Path $target 'ChatHub.exe') -WorkingDirectory $target
        } else {
            $target = $root
            Install-ChatHub $source $target (Join-Path $root ('backups\before-' + $env:CH_UPDATE_VERSION + '-' + [guid]::NewGuid().ToString('N')))
        }
        try { [IO.Directory]::Delete($stage,$true) } catch {}
    } catch {
        Add-Type -AssemblyName System.Windows.Forms
        [void][Windows.Forms.MessageBox]::Show('Cập nhật chưa hoàn tất. Kiểm tra quyền ghi, thư mục backups và các tệp đang mở.','ChatHub')
        exit 1
    }
    exit 0
}

[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$headers = @{ 'User-Agent' = 'ChatHub-Updater'; 'Accept' = 'application/vnd.github+json' }
$action = $env:CH_UPDATE_ACTION
if ($action -eq 'check') {
    try {
        $release = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases/latest" -Headers $headers -UseBasicParsing -TimeoutSec 25
    } catch { exit 3 }
    # v1.0.0 retains the old tag and ZIP name so date-based clients can upgrade.
    if ($release.tag_name -cmatch '^v[0-9]{4}\.[0-9]{2}\.[0-9]{2}(-[0-9]+)?-portable$') { exit 2 }
    if ($release.tag_name -cnotmatch '^v(.+)$') { exit 4 }
    $version = $Matches[1]
    if ((Get-BuildNumber $version) -le (Get-BuildNumber $env:CH_UPDATE_CURRENT)) { exit 2 }
    $asset = @($release.assets | Where-Object { $_.name -ceq ($prefix + 'v' + $version + '.zip') })
    if ($asset.Count -ne 1 -or $asset[0].size -gt 512MB -or $asset[0].digest -notmatch '^sha256:([a-f0-9]{64})$') { exit 4 }
    Write-Output ($version + ' ' + $Matches[1])
    exit 0
}
if ($action -eq 'manual') {
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName Microsoft.VisualBasic
    $picker = New-Object Windows.Forms.OpenFileDialog
    $picker.Filter = 'ChatHub Portable |ChatHub-Portable-Windows-x64-*.zip'
    if ($picker.ShowDialog() -ne 'OK') { exit 5 }
    $file = $picker.FileName
    if ($picker.SafeFileName -cnotmatch '^ChatHub-Portable-Windows-x64-v(.+)\.zip$') { exit 4 }
    $version = $Matches[1]
    if ((Get-BuildNumber $version) -le (Get-BuildNumber $env:CH_UPDATE_CURRENT)) { exit 2 }
    $digest = [Microsoft.VisualBasic.Interaction]::InputBox('Dán mã SHA-256 của ZIP Portable từ GitHub Releases của Quyen0305/ChatHub.', 'ChatHub v' + $version).Trim()
    if (!$digest) { exit 5 }
} elseif ($action -eq 'download') {
    $version = $env:CH_UPDATE_VERSION
    $digest = $env:CH_UPDATE_HASH
    $file = Join-Path $stage 'update.zip'
    if ((Get-BuildNumber $version) -le (Get-BuildNumber $env:CH_UPDATE_CURRENT)) { exit 2 }
    $url = "https://github.com/$repo/releases/download/v$version/${prefix}v$version.zip"
    try {
        Invoke-WebRequest -Uri $url -UserAgent 'ChatHub-Updater' -UseBasicParsing -OutFile $file -TimeoutSec 600
    } catch { exit 3 }
} else { exit 1 }
try { Expand-VerifiedPackage $file $digest $stage } catch { exit 4 }
if ($action -eq 'download') { [IO.File]::Delete($file) }
Write-Output $version
