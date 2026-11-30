# Builds loadfix/starlink-loadfix.jar (committed; the launcher embeds it). Needs JDK 21 and a game installed by the launcher.
$ErrorActionPreference = 'Stop'
$jdk = 'C:\Program Files\Java\jdk-21\bin'
$lib = "$env:APPDATA\.starlink_launcher\libraries"
$cp = @(
    "$lib\net\neoforged\neoforge\21.1.265\neoforge-21.1.265-client.jar",
    "$lib\net\neoforged\neoforge\21.1.265\neoforge-21.1.265-universal.jar",
    (Get-ChildItem "$lib\net\minecraft\client" -Recurse -Filter *-srg.jar | Select-Object -First 1).FullName,
    (Get-ChildItem "$lib\net\fabricmc\sponge-mixin" -Recurse -Filter *.jar | Select-Object -First 1).FullName
) -join ';'
$out = Join-Path $PSScriptRoot 'build'
Remove-Item $out -Recurse -Force -ErrorAction SilentlyContinue
& "$jdk\javac.exe" --release 21 -proc:none -cp $cp -d $out (Get-ChildItem "$PSScriptRoot\src" -Recurse -Filter *.java).FullName
if ($LASTEXITCODE) { throw 'javac failed' }
Copy-Item "$PSScriptRoot\resources\*" $out -Recurse
Remove-Item "$PSScriptRoot\starlink-loadfix.jar" -ErrorAction SilentlyContinue
& "$jdk\jar.exe" --create --file "$PSScriptRoot\starlink-loadfix.jar" -C $out .
if ($LASTEXITCODE) { throw 'jar failed' }
Remove-Item $out -Recurse -Force
