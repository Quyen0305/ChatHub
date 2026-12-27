"""Build the offline Windows preview from x64 MSVC and a pinned WebView2 loader."""
import hashlib
import io
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import urllib.request
import zipfile

root = Path(__file__).resolve().parent
os.chdir(root)
sp.run([sys.executable, 'build.py'], check=True)
version = '1.0.4402.50'
digest = 'ce932a5fc2e49a050839434eec3d31f8ff0b7cb8e2ffcc79cb541b256f4b1f2b'
sdk = Path(tempfile.gettempdir()) / ('chathub-halonge-sdk-' + version)
sdk.mkdir(exist_ok=True)
cache = sdk/'WebView2.nupkg'
url = f'https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/{version}/microsoft.web.webview2.{version}.nupkg'
data = cache.read_bytes() if cache.exists() else urllib.request.urlopen(url, timeout=60).read()
if hashlib.sha256(data).hexdigest() != digest:
    raise ValueError('Unexpected WebView2 SDK checksum')
if not cache.exists():
    cache.write_bytes(data)
with zipfile.ZipFile(io.BytesIO(data)) as z:
    for asset in ['build/native/include/WebView2.h','build/native/x64/WebView2LoaderStatic.lib']:
        z.extract(asset,sdk)
    (root.parent/'WebView2-LICENSE.txt').write_bytes(z.read('LICENSE.txt'))

vswhere = Path(os.environ['ProgramFiles(x86)'])/'Microsoft Visual Studio/Installer/vswhere.exe'
vs = sp.check_output([str(vswhere),'-latest','-products','*','-requires','Microsoft.VisualStudio.Component.VC.Tools.x86.x64','-property','installationPath'],text=True).strip()
vcvars = Path(vs)/'VC/Auxiliary/Build/vcvars64.bat'
env = os.environ.copy()
with tempfile.TemporaryDirectory(prefix='halong-build-') as work:
    build = Path(work)
    cmd = build/'compile.cmd'
    cmd.write_text(r'''@echo off
call "%MSVC_ENV%" >nul || exit /b 1
rc /nologo /fo "%BUILD%\preview.res" preview.rc || exit /b 1
cl /nologo /std:c++20 /utf-8 /W4 /O2 /MT /EHsc /DUNICODE /D_UNICODE /I"%SDK%\build\native\include" /Fo"%BUILD%\preview.obj" preview.cpp /link /subsystem:windows /out:..\ChatHub-Ha-Long.exe "%BUILD%\preview.res" "%SDK%\build\native\x64\WebView2LoaderStatic.lib" user32.lib shlwapi.lib shell32.lib ole32.lib oleaut32.lib gdi32.lib version.lib advapi32.lib
''',encoding='ascii')
    env.update(MSVC_ENV=str(vcvars),SDK=str(sdk),BUILD=str(build))
    sp.run(['cmd.exe','/d','/c',str(cmd)],env=env,check=True)
print(root.parent/'ChatHub-Ha-Long.exe')
