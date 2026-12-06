$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    foreach ($tool in @('cargo','node.exe','npm.cmd','go','gcc')) {
        if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "Missing build tool: $tool" }
    }
    $env:GOTELEMETRY = 'off'
    $env:GOPATH = Join-Path $PSScriptRoot '.cache/go'
    $env:GOMODCACHE = Join-Path $env:GOPATH 'pkg/mod'
    $env:GOCACHE = Join-Path $PSScriptRoot '.cache/go-build'
    $env:CGO_ENABLED = '1'
    $env:CGO_LDFLAGS = '-static'
    New-Item -ItemType Directory -Path 'bin' -Force | Out-Null
    npm.cmd ci --prefix workers/zalo --ignore-scripts --no-audit --no-fund
    if ($LASTEXITCODE) { throw 'Zalo dependency install failed' }
    node --test workers/zalo/normalize.test.mjs workers/zalo/history.test.mjs workers/zalo/phone-sync.test.mjs workers/zalo/call-signaling.test.mjs
    if ($LASTEXITCODE) { throw 'Zalo tests failed' }
    cargo test --locked
    if ($LASTEXITCODE) { throw 'Rust tests failed' }
    cargo build --release --locked
    if ($LASTEXITCODE) { throw 'Rust build failed' }
    Push-Location workers/zalo-call
    try {
        cargo test
        if ($LASTEXITCODE) { throw 'Zalo call engine tests failed' }
        cargo build --release
        if ($LASTEXITCODE) { throw 'Zalo call engine build failed' }
        Copy-Item -LiteralPath 'target/release/chathub-zcall.exe' -Destination '../../bin/chathub-zcall.exe' -Force
    } finally { Pop-Location }
    Push-Location workers/messenger
    try {
        go test ./...
        if ($LASTEXITCODE) { throw 'Messenger tests failed' }
        go build -trimpath -ldflags '-s -w' -o ../../bin/messenger-browser.exe .
        if ($LASTEXITCODE) { throw 'Messenger build failed' }
    } finally { Pop-Location }
    Copy-Item -LiteralPath 'target/release/chat-hub.exe' -Destination 'ChatHub.exe' -Force
    Write-Output "Build complete: $(Join-Path $PSScriptRoot 'ChatHub.exe')"
} finally { Pop-Location }
