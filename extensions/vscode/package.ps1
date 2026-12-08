param(
    [string]$ReleaseDir = (Join-Path $PSScriptRoot '../../target/release'),
    [string]$OutputPath
)

$ErrorActionPreference = 'Stop'
$manifest = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'package.json') -Raw | ConvertFrom-Json
$release = (Resolve-Path -LiteralPath $ReleaseDir).Path
$cli = Join-Path $release 'mmaeterm.exe'
$desktop = Join-Path $release 'mmaeterm-desktop.exe'
if (!(Test-Path -LiteralPath $desktop -PathType Leaf)) { throw 'Falta mmaeterm-desktop.exe en release.' }
$core = & $cli capabilities --json | ConvertFrom-Json
if ($LASTEXITCODE -ne 0 -or $core.version -ne $manifest.version -or $core.protocol -ne 1) {
    throw 'La versión del núcleo no coincide con la extensión.'
}
if (!$OutputPath) {
    $OutputPath = Join-Path $release "mmaeterm-vscode-$($manifest.version)-win32-x64.vsix"
}
$destination = [IO.Path]::GetFullPath($OutputPath)
$temp = "$destination.$([Guid]::NewGuid().ToString('N')).tmp"
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$files = [ordered]@{
    'extension/package.json' = (Join-Path $PSScriptRoot 'package.json')
    'extension/extension.js' = (Join-Path $PSScriptRoot 'extension.js')
    'extension/core.js' = (Join-Path $PSScriptRoot 'core.js')
    'extension/README.md' = (Join-Path $PSScriptRoot 'README.md')
    'extension/bin/mmaeterm.exe' = $cli
    'extension/bin/mmaeterm-desktop.exe' = $desktop
}
foreach ($file in $files.Values) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "No se encontró $file" }
}
$escape = { param($value) [Security.SecurityElement]::Escape([string]$value) }
$id = & $escape $manifest.name
$publisher = & $escape $manifest.publisher
$version = & $escape $manifest.version
$displayName = & $escape $manifest.displayName
$description = & $escape $manifest.description
$engine = & $escape $manifest.engines.vscode
$vsixManifest = @"
<?xml version="1.0" encoding="utf-8"?>
<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011">
  <Metadata>
    <Identity Id="$id" Publisher="$publisher" Version="$version" Language="en-US" TargetPlatform="win32-x64"/>
    <DisplayName>$displayName</DisplayName>
    <Description>$description</Description>
    <Categories>Other</Categories>
    <Properties>
      <Property Id="Microsoft.VisualStudio.Code.Engine" Value="$engine"/>
      <Property Id="Microsoft.VisualStudio.Code.ExtensionKind" Value="ui"/>
      <Property Id="Microsoft.VisualStudio.Code.ExecutesCode" Value="true"/>
    </Properties>
  </Metadata>
  <Installation><InstallationTarget Id="Microsoft.VisualStudio.Code"/></Installation>
  <Dependencies/>
  <Assets>
    <Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true"/>
    <Asset Type="Microsoft.VisualStudio.Services.Content.Details" Path="extension/README.md" Addressable="true"/>
  </Assets>
</PackageManifest>
"@
$contentTypes = @'
<?xml version="1.0" encoding="utf-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension=".exe" ContentType="application/octet-stream"/>
  <Default Extension=".js" ContentType="application/javascript"/>
  <Default Extension=".json" ContentType="application/json"/>
  <Default Extension=".md" ContentType="text/markdown"/>
  <Default Extension=".vsixmanifest" ContentType="text/xml"/>
</Types>
'@
function Write-ZipText($archive, [string]$name, [string]$text) {
    $entry = $archive.CreateEntry($name)
    $writer = [IO.StreamWriter]::new($entry.Open(), [Text.UTF8Encoding]::new($false))
    try { $writer.Write($text) } finally { $writer.Dispose() }
}
try {
    $archive = [IO.Compression.ZipFile]::Open($temp, [IO.Compression.ZipArchiveMode]::Create)
    try {
        Write-ZipText $archive 'extension.vsixmanifest' $vsixManifest
        Write-ZipText $archive '[Content_Types].xml' $contentTypes
        foreach ($entry in $files.GetEnumerator()) {
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $entry.Value, $entry.Key, [IO.Compression.CompressionLevel]::Optimal)
        }
    } finally { $archive.Dispose() }
    Move-Item -LiteralPath $temp -Destination $destination -Force
    Write-Output $destination
} finally {
    if (Test-Path -LiteralPath $temp -PathType Leaf) { Remove-Item -LiteralPath $temp }
}
