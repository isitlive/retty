# Build a per-user x64 MSI and a self-contained ZIP with WiX 3.
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Run on x64 Windows with MSVC, Windows SDK and WiX 3.' }
Set-Location (Join-Path $PSScriptRoot '..')

function Invoke-BuildTool([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program exited with $LASTEXITCODE" }
}

$wix = if ($env:WIX) { Join-Path $env:WIX 'bin' } else { (Get-Command candle.exe).DirectoryName }
$sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$rc = Get-ChildItem "$sdk\*\x64\rc.exe" | Sort-Object FullName -Descending | Select-Object -First 1
if (!$rc) { throw 'Cannot find rc.exe in the Windows SDK.' }
$version = ((cargo pkgid -p retty --locked) -split '[#@]')[-1]
if ($LASTEXITCODE -ne 0 -or $version -notmatch '^\d+\.\d+\.\d+$') { throw 'MSI needs a numeric x.y.z version.' }
if (!$env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = 'target' }
$target = [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR, $PWD.Path)
$dest = Join-Path $target 'installers'
$work = Join-Path $target ("installer-" + [guid]::NewGuid().ToString('N'))
$root = Join-Path $work 'Retty'
$helpersStage = Join-Path $target 'release\helpers'
$base = "Retty-$version-windows-x86_64"
if (Test-Path $dest) { Remove-Item -LiteralPath $dest -Recurse -Force }
New-Item -ItemType Directory -Force -Path $root, (Join-Path $root 'helpers'), $helpersStage, $dest | Out-Null
try {
    # Reuse prebuilt dual-arch static Linux retty-net-helper payloads when provided by CI;
    # otherwise cross-build them locally with Rust's bundled rust-lld.exe (#35).
    if ($env:RETTY_PREBUILT_PAYLOADS_DIR) {
        $prebuilt = (Resolve-Path $env:RETTY_PREBUILT_PAYLOADS_DIR).Path
        foreach ($arch in 'x86_64', 'aarch64') {
            $helperName = "retty-net-helper-linux-$arch"
            $srcHelper = Join-Path $prebuilt "helpers\$helperName"
            if (!(Test-Path $srcHelper -PathType Leaf)) {
                throw "Missing prebuilt Linux helper: $srcHelper"
            }
            Copy-Item $srcHelper (Join-Path $helpersStage $helperName) -Force
            Copy-Item $srcHelper (Join-Path $root "helpers\$helperName") -Force
        }
    } else {
        $hostTriple = ((rustc -vV) | Select-String '^host:\s*(.+)$').Matches[0].Groups[1].Value.Trim()
        $sysroot = (rustc --print sysroot).Trim()
        $rustLld = Join-Path $sysroot "lib\rustlib\$hostTriple\bin\rust-lld.exe"
        if (!(Test-Path $rustLld)) { throw "Rust's rust-lld.exe was not found at $rustLld." }
        foreach ($arch in 'x86_64', 'aarch64') {
            $muslTarget = "$arch-unknown-linux-musl"
            $libdir = (rustc --print target-libdir --target $muslTarget).Trim()
            if (!(Test-Path $libdir) -or !(Get-ChildItem "$libdir\libstd-*.rlib" -ErrorAction SilentlyContinue)) {
                Invoke-BuildTool rustup @('target','add',$muslTarget)
            }
            $linkerEnv = "CARGO_TARGET_$($muslTarget.ToUpperInvariant().Replace('-','_'))_LINKER"
            Set-Item -Path "Env:$linkerEnv" -Value $rustLld
            Invoke-BuildTool cargo @('build','--locked','--release','-p','retty-net-helper','--target',$muslTarget)
            $srcHelper = Join-Path $target "$muslTarget\release\retty-net-helper"
            $helperName = "retty-net-helper-linux-$arch"
            Copy-Item $srcHelper (Join-Path $helpersStage $helperName) -Force
            Copy-Item $srcHelper (Join-Path $root "helpers\$helperName") -Force
        }
    }
    $env:RETTY_HELPER_PAYLOAD_DIR = $helpersStage

    $resource = Join-Path $work 'Retty.res'
    '1 ICON "assets/retty.ico"' | Set-Content "$work\Retty.rc" -Encoding ascii
    Invoke-BuildTool $rc.FullName @('/nologo','/fo',$resource,"$work\Retty.rc")
    Invoke-BuildTool cargo @('rustc','--locked','--release','--package','retty','--bin','retty',
        '--target','x86_64-pc-windows-msvc','--','-C',"link-arg=$resource")
    Copy-Item "$target\x86_64-pc-windows-msvc\release\retty.exe" $root
    Copy-Item LICENSE, README.md, CONTRIBUTING.md, assets/retty.ico, assets/fonts/Manrope-OFL.txt, assets/Lucide-LICENSE.txt $root
    New-Item -ItemType Directory -Path "$root\docs", "$root\assets", "$root\daemon", "$root\net" | Out-Null
    Copy-Item docs/architecture.md, docs/design.md, docs/interaction.md, docs/progress.md, docs/terminal-compatibility.md "$root\docs"
    Copy-Item assets/icon.png "$root\assets"
    Copy-Item daemon/README.md "$root\daemon"
    Copy-Item net/README.md "$root\net"
    Copy-Item assets/fonts/OFL.txt "$root\JetBrainsMono-OFL.txt"
    Compress-Archive -Path $root -DestinationPath "$work\$base.zip"
    Invoke-BuildTool "$wix\candle.exe" @('-nologo','-arch','x64',"-dSource=$root","-dVersion=$version",
        '-out',"$work\Retty.wixobj",'scripts/windows/Retty.wxs')
    Invoke-BuildTool "$wix\light.exe" @('-nologo','-out',"$work\$base.msi","$work\Retty.wixobj")
    foreach ($file in "$base.msi", "$base.zip") {
        $hash = (Get-FileHash "$work\$file" -Algorithm SHA256).Hash.ToLowerInvariant()
        [IO.File]::WriteAllText("$work\$file.sha256", "$hash  $file`n", [Text.Encoding]::ASCII)
        Move-Item "$work\$file", "$work\$file.sha256" -Destination $dest -Force
        Write-Output "Packaged $dest\$file"
    }
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force
}
