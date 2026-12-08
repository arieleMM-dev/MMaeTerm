param(
    [Parameter(Mandatory)][string]$VsixPath,
    [string]$CodeExe,
    [switch]$WithWsl
)

$ErrorActionPreference = 'Stop'
$vsix = (Resolve-Path -LiteralPath $VsixPath).Path
if (!$CodeExe) {
    $codeCmd = (Get-Command code.cmd -ErrorAction Stop).Source
    $CodeExe = Join-Path (Split-Path -Parent (Split-Path -Parent $codeCmd)) 'Code.exe'
}
$code = (Resolve-Path -LiteralPath $CodeExe).Path
$cli = Join-Path (Split-Path -Parent $code) 'bin/code.cmd'
$tempParent = [IO.Path]::GetTempPath()
$testRoot = Join-Path $tempParent ('mmaeterm-vscode-test-' + [Guid]::NewGuid().ToString('N'))
New-Item -Path $testRoot -ItemType Directory | Out-Null
$root = (Resolve-Path -LiteralPath $testRoot).Path
try {
    $userData = Join-Path $root 'user'
    $extensionDir = Join-Path $root 'extensions'
    $localData = Join-Path $root 'localdata'
    $fixture = Join-Path $root 'fixture'
    New-Item -ItemType Directory -Path $localData | Out-Null
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'fixture') -Destination $fixture -Recurse
    git -C $fixture init --quiet
    if ($LASTEXITCODE -ne 0) { throw 'No se pudo preparar el repo Git sintético.' }
    & $cli --user-data-dir $userData --extensions-dir $extensionDir --install-extension $vsix --force
    if ($LASTEXITCODE -ne 0) { throw 'No se pudo instalar el VSIX en el perfil aislado.' }
    $manifest = Get-Content -LiteralPath (Join-Path $PSScriptRoot '../package.json') -Raw | ConvertFrom-Json
    $extension = Join-Path $extensionDir "$($manifest.publisher).$($manifest.name)-$($manifest.version)"
    $core = Join-Path $extension 'bin/mmaeterm.exe'
    $originalLocalData = $env:LOCALAPPDATA
    try {
        $env:LOCALAPPDATA = $localData
        & $core workspace add vscode-test --cwd $fixture --shell cmd
        if ($LASTEXITCODE -ne 0) { throw 'No se pudo crear el workspace sintético.' }
    } finally { $env:LOCALAPPDATA = $originalLocalData }
    $info = [Diagnostics.ProcessStartInfo]::new($code)
    $info.UseShellExecute = $false
    $info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.Environment['LOCALAPPDATA'] = $localData
    $info.Environment['MMAETERM_TEST_WORKSPACE'] = '1'
    $info.Environment['MMAETERM_TEST_WSL'] = [string][int]$WithWsl.IsPresent
    if ($WithWsl) {
        $info.Environment['MMAETERM_WSL_TEST'] = 'WSL-ENV-OK'
        $info.Environment['WSLENV'] = (@($env:WSLENV, 'MMAETERM_WSL_TEST') | Where-Object { $_ }) -join ':'
    }
    $testPath = Join-Path $PSScriptRoot 'smoke.js'
    foreach ($arg in @('--user-data-dir', $userData, '--extensions-dir', $extensionDir,
        "--extensionDevelopmentPath=$extension", "--extensionTestsPath=$testPath",
        '--disable-workspace-trust', '--skip-welcome', '--skip-release-notes',
        '--disable-telemetry', '--disable-updates', '--disable-extension', 'vscode.git', $fixture)) {
        $info.ArgumentList.Add($arg)
    }
    $process = [Diagnostics.Process]::Start($info)
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if (!$process.WaitForExit(130000)) {
            $process.Kill($true)
            $process.WaitForExit()
            throw 'La prueba de VS Code agotó su tiempo.'
        }
        $stdout.GetAwaiter().GetResult()
        $stderr.GetAwaiter().GetResult()
        if ($process.ExitCode -ne 0) { throw "Pruebas de VS Code: código $($process.ExitCode)" }
    } finally { $process.Dispose() }
} finally {
    $resolved = (Resolve-Path -LiteralPath $root -ErrorAction SilentlyContinue).Path
    if ($resolved -eq $root -and (Split-Path -Parent $resolved) -eq (Resolve-Path -LiteralPath $tempParent).Path.TrimEnd('\') -and
        (Split-Path -Leaf $resolved) -like 'mmaeterm-vscode-test-*') {
        for ($attempt=0; $attempt -lt 5; $attempt++) {
            try {
                Remove-Item -LiteralPath $resolved -Recurse -Force -ErrorAction Stop
                break
            } catch {
                if (!(Test-Path -LiteralPath $resolved)) { break }
                if ($attempt -eq 4) { throw }
                Start-Sleep -Milliseconds 500
            }
        }
    }
}
