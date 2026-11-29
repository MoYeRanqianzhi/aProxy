@echo off
rem aProxy bootstrap installer (cmd fallback).
rem
rem WHY ASCII: cmd parses batch files with the active OEM code page; UTF-8
rem Chinese comments/strings get mis-tokenized even after `chcp 65001`
rem (byte-level line-splitting artifacts, observed on Win11 26200). The
rem architecture and probe errors are decoded by PowerShell instead. The
rem primary installers with localized output are scripts/install.ps1 and
rem scripts/install.sh - use those unless PowerShell is unavailable.
rem
rem Usage: scripts\install.cmd [--pre] [tag]
rem   tag = a version from the Releases page, vX.Y.Z or vX.Y.Z-alpha.N;
rem   omitted = pick a release by the rules below.
rem   --pre (or APROXY_PRE=1) also allows prereleases.
rem Release selection (no explicit tag): only tags matching the project version
rem   grammar vX.Y.Z or vX.Y.Z-(alpha|beta|rc).N are considered (the repo also
rem   hosts format-v* releases, and historical test tags such as
rem   v0.1.0-alpha.12t3 would outrank alpha.17 under semver), drafts skipped.
rem   Default = highest stable version. Were there no v* stable release at
rem   all, it would fall back to the highest-versioned prerelease with a note
rem   (only a safety net: stable releases exist since v0.1.0).
rem   --pre = the highest version, prerelease or not (same rule as
rem   `aproxy install --pre`: by version number, not by creation time).
rem Env:
rem   APROXY_HOME       root dir (default %USERPROFILE%\.aproxy); a value of only
rem                     spaces counts as unset, any other must be an absolute path
rem   APROXY_NO_SKILLS  1 = skip skill docs
rem   APROXY_PRE        1 = same as --pre
rem
rem First install only - upgrades are managed by `aproxy install`.
rem cmd has no built-in HTTP client, so downloads delegate to PowerShell's
rem Invoke-WebRequest (system built-in); all logic stays here in cmd.

setlocal enabledelayedexpansion

set "REPO=MoYeRanqianzhi/aProxy"

rem ---- aProxy home: permanent compatibility contract C1, the same rule as the
rem ---- aproxy binary (with a different rule this script would install into a
rem ---- directory the binary does not treat as its home).
rem ---- APROXY_HOME unset or only spaces counts as unset: the home is
rem ---- %USERPROFILE%\.aproxy. With USERPROFILE empty the binary asks the system
rem ---- for the profile folder; cmd cannot, so it asks for APROXY_HOME instead.
rem ---- Any other value is used as-is (not trimmed) and must be an absolute
rem ---- path - a drive letter followed by :\ or :/, or \\ or // (UNC) - else
rem ---- refuse and install nothing: a relative path resolves to a different
rem ---- directory from each working directory. Only spaces count as blank here;
rem ---- a value of tabs or other blanks fails the absolute-path check and is
rem ---- refused, never installed somewhere else. Delayed expansion (!VAR!)
rem ---- keeps quotes and metacharacters in the value inert. Every exit /b
rem ---- here sits at the top level: `cmd /c install.cmd` reports exit code 0
rem ---- for an exit /b 1 run inside a parenthesized block that still has
rem ---- commands after it, even after an inner block (observed on Win11
rem ---- 26200). ----
set "HOME_DIR="
set "HOME_TEST="
if defined APROXY_HOME set "HOME_TEST=!APROXY_HOME: =!"
if defined HOME_TEST goto :home_given
if not defined USERPROFILE goto :home_no_profile
set "HOME_DIR=!USERPROFILE!\.aproxy"
goto :home_ok
:home_no_profile
echo USERPROFILE is empty, so the default home cannot be determined. Set APROXY_HOME to an absolute path and retry. Nothing was installed. 1>&2
exit /b 1
:home_given
set "HOME_DIR=!APROXY_HOME!"
if "!HOME_DIR:~0,2!"=="\\" goto :home_ok
if "!HOME_DIR:~0,2!"=="//" goto :home_ok
for %%D in (A B C D E F G H I J K L M N O P Q R S T U V W X Y Z) do (
    if /i "!HOME_DIR:~0,3!"=="%%D:\" goto :home_ok
    if /i "!HOME_DIR:~0,3!"=="%%D:/" goto :home_ok
)
echo APROXY_HOME must be an absolute path such as C:\aproxy, got "!HOME_DIR!". A relative path resolves to a different directory from each working directory. Fix it or unset it (default: %%USERPROFILE%%\.aproxy). Nothing was installed. 1>&2
exit /b 1
:home_ok
set "BIN_DIR=%HOME_DIR%\bin"
set "SKILLS_DIR=%HOME_DIR%\skills"
set "TMP_DIR=%HOME_DIR%\install\bootstrap"
set "UA=aproxy-install-script"

rem ---- Arguments: [--pre] [tag] ----
set "TAG="
set "WANT_PRE=0"
if "%APROXY_PRE%"=="1" set "WANT_PRE=1"
:parse
if "%~1"=="" goto :parsed
if /i "%~1"=="--pre" (
    set "WANT_PRE=1"
) else if /i "%~1"=="-Pre" (
    set "WANT_PRE=1"
) else (
    set "TAG=%~1"
)
shift
goto :parse
:parsed

rem ---- The tag ends up inside URLs and PowerShell command strings: restrict
rem ---- the character set (delayed expansion keeps metacharacters inert) ----
if defined TAG (
    echo "!TAG!"| findstr /r /c:"^\"[A-Za-z0-9._-][A-Za-z0-9._-]*\"$" >nul
    if errorlevel 1 (
        echo Invalid tag 1>&2
        exit /b 1
    )
)

rem ---- Already-installed check: upgrades belong to `aproxy install` ----
if exist "%BIN_DIR%\aproxy.exe" (
    echo aProxy is already installed at %BIN_DIR%\aproxy.exe - this script will not overwrite it.
    echo To upgrade, run: aproxy install
    exit /b 0
)

rem ---- Resolve the release tag when none was given. One PowerShell command:
rem ---- fetch up to 100 releases, drop drafts and tags outside the version
rem ---- grammar (format-v*, historical test tags), sort by version number,
rem ---- then apply the selection rules above. usebackq lets the PowerShell code
rem ---- use single quotes freely. Keep this free of exclamation marks (delayed
rem ---- expansion is on). The fallback note goes to stderr so only the tag is
rem ---- captured. ----
if not defined TAG (
    for /f "usebackq delims=" %%T in (`powershell -NoProfile -Command "$ErrorActionPreference='Stop'; try { $raw=@(Invoke-RestMethod -Uri 'https://api.github.com/repos/%REPO%/releases?per_page=100' -Headers @{'User-Agent'='%UA%'}) } catch { [Console]::Error.WriteLine('Cannot list releases: ' + $_); exit 1 }; $g='^v(\d+)\.(\d+)\.(\d+)(?:-(alpha|beta|rc)\.(\d+))?$'; $a=@(@(foreach($r in $raw){foreach($i in @($r)){$i}}) | Where-Object { $_.tag_name -and -not $_.draft -and $_.tag_name -match $g }); $k={ $m=[regex]::Match($_.tag_name,$g); $rk=switch($m.Groups[4].Value){'alpha'{0} 'beta'{1} 'rc'{2} default{3}}; $n=0; if ($m.Groups[5].Success) { $n=[long]$m.Groups[5].Value }; '{0:D10}.{1:D10}.{2:D10}.{3}.{4:D10}' -f [long]$m.Groups[1].Value,[long]$m.Groups[2].Value,[long]$m.Groups[3].Value,$rk,$n }; $s=@($a | Sort-Object $k -Descending); if ('%WANT_PRE%' -eq '1') { $t=$s | Select-Object -First 1 } else { $t=$s | Where-Object { -not $_.prerelease -and $_.tag_name -notmatch '-' } | Select-Object -First 1; if (-not $t) { $t=$s | Select-Object -First 1; if ($t) { [Console]::Error.WriteLine('NOTE: no stable v* release yet, falling back to the highest-versioned prerelease ' + $t.tag_name) } } }; if ($t) { $t.tag_name }"`) do set "TAG=%%T"
)
if not defined TAG (
    echo Cannot resolve a release ^(no installable v* release, or network unavailable^) 1>&2
    exit /b 1
)
echo Installing aProxy %TAG%

rem A WOW or emulated shell reports its own architecture in PROCESSOR_ARCHITECTURE.
rem Baseline names are also the names used by the single-variant 0.1.x releases.
set "ARCH=!PROCESSOR_ARCHITEW6432!"
if not defined ARCH set "ARCH=!PROCESSOR_ARCHITECTURE!"
set "ASSET="
if /i "!ARCH!"=="AMD64" set "ASSET=aproxy-x86_64-pc-windows-msvc.exe"
if /i "!ARCH!"=="x86" set "ASSET=aproxy-i686-pc-windows-msvc.exe"
if /i "!ARCH!"=="ARM64" set "ASSET=aproxy-aarch64-pc-windows-msvc.exe"
if defined ASSET goto :asset_selected
set "BOOTSTRAP_ERROR_VALUE=!ARCH!"
call :bootstrap_error "5peg5rOV6K+G5Yir6L+Z5Y+w5py65Zmo55qE5aSE55CG5Zmo5p625p6E77yIezB977yJ77yM5rKh5pyJ5a6J6KOF5Lu75L2V5Lic6KW/44CC"
exit /b 1
:asset_selected
set "BASE=https://github.com/%REPO%/releases/download/%TAG%"

rem ---- The home will hold plaintext keys, logs and cached request bodies, so
rem ---- only its owner may access it. When this script creates it, replace the
rem ---- inherited ACL with an explicit one: the current user, SYSTEM (S-1-5-18)
rem ---- and Administrators (S-1-5-32-544), full control, inherited by children.
rem ---- SIDs rather than names: names change with the system language. An
rem ---- existing home is left to aproxy, which tightens a home that belongs to
rem ---- the current user the next time it writes into it. ----
if not exist "%HOME_DIR%\" (
    mkdir "%HOME_DIR%" 2>nul
    set "ME_SID="
    for /f "usebackq delims=" %%S in (`powershell -NoProfile -Command "[System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value"`) do set "ME_SID=%%S"
    if not defined ME_SID (
        echo Cannot determine the current user, so the access rights of %HOME_DIR% cannot be set. 1>&2
        exit /b 1
    )
    icacls "%HOME_DIR%" /inheritance:r /grant:r "*!ME_SID!:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" >nul
    if errorlevel 1 (
        echo Cannot set the access rights of %HOME_DIR%. 1>&2
        exit /b 1
    )
)
mkdir "%BIN_DIR%" 2>nul
mkdir "%SKILLS_DIR%" 2>nul
mkdir "%TMP_DIR%" 2>nul

rem ---- Download binary + verify + place ----
echo Downloading %ASSET% ...
powershell -NoProfile -Command "try { Invoke-WebRequest -Uri '%BASE%/%ASSET%' -OutFile '%TMP_DIR%\aproxy.exe' -UserAgent '%UA%' } catch { if ($env:TAG -like 'v0.1.*' -and $_.Exception.Response -and [int]$_.Exception.Response.StatusCode -eq 404) { exit 2 }; exit 1 }"
if errorlevel 2 goto :legacy_asset_unavailable
if errorlevel 1 (
    echo Download failed 1>&2
    rd /s /q "%TMP_DIR%" 2>nul
    exit /b 1
)
powershell -NoProfile -Command "try { Invoke-WebRequest -Uri '%BASE%/%ASSET%.sha256' -OutFile '%TMP_DIR%\aproxy.exe.sha256' -UserAgent '%UA%' } catch { exit 1 }"
if errorlevel 1 (
    echo Checksum download failed 1>&2
    rd /s /q "%TMP_DIR%" 2>nul
    exit /b 1
)
rem SHA256 via certutil (cmd-native, immune to PSModulePath pollution in
rem Git Bash -> cmd -> powershell chains; Get-FileHash breaks there)
set "ACTUAL="
for /f "delims=" %%H in ('certutil -hashfile "%TMP_DIR%\aproxy.exe" SHA256 ^| findstr /r /i "^[0-9a-f]*$"') do set "ACTUAL=%%H"
set "EXPECTED="
for /f %%X in (%TMP_DIR%\aproxy.exe.sha256) do if not defined EXPECTED set "EXPECTED=%%X"
if /i not "%ACTUAL%"=="%EXPECTED%" (
    echo SHA256 mismatch: expected %EXPECTED% got %ACTUAL% 1>&2
    rd /s /q "%TMP_DIR%" 2>nul
    exit /b 1
)

rem A matching checksum does not establish that this machine can run the image.
"!TMP_DIR!\aproxy.exe" --version <nul >nul 2>nul
if errorlevel 1 goto :cannot_run
if not errorlevel 0 goto :cannot_run

move /y "%TMP_DIR%\aproxy.exe" "%BIN_DIR%\aproxy.exe" >nul

rem No fallback entry script (aproxy.bat) here: this script only does first
rem installs, and `aproxy install` writes bin\aproxy.bat itself before every
rem binary swap - the only time aproxy.exe can be briefly missing.

rem ---- Skill docs (optional: failure does not affect the install) ----
if "%APROXY_NO_SKILLS%"=="1" goto :done
echo Downloading skills aproxy-skills.zip ...
powershell -NoProfile -Command "try { Invoke-WebRequest -Uri '%BASE%/aproxy-skills.zip' -OutFile '%TMP_DIR%\aproxy-skills.zip' -UserAgent '%UA%'; Invoke-WebRequest -Uri '%BASE%/aproxy-skills.zip.sha256' -OutFile '%TMP_DIR%\aproxy-skills.zip.sha256' -UserAgent '%UA%' } catch { exit 1 }"
if errorlevel 1 (
    echo Skill docs download failed - skipped ^(does not affect the install; retry later via aproxy install --skills-only^)
    goto :done
)
powershell -NoProfile -Command "try { $e = (Get-Content '%TMP_DIR%\aproxy-skills.zip.sha256' -Raw).Trim().Split(' ')[0].ToLower(); $ok = $false; try { $h = certutil -hashfile '%TMP_DIR%\aproxy-skills.zip' SHA256 | Select-String -Pattern '^[0-9a-f]+$'; if ($h -and $h.Matches[0].Value.ToLower() -eq $e) { $ok = $true } } catch {}; if (-not $ok) { exit 1 }; Expand-Archive '%TMP_DIR%\aproxy-skills.zip' '%SKILLS_DIR%' -Force; Write-Host ('Skill docs placed at ' + '%SKILLS_DIR%') } catch { exit 1 }"
if errorlevel 1 (
    echo Skill docs verify/extract failed - skipped ^(does not affect the install^)
    goto :done
)

:done
rd /s /q "%TMP_DIR%" 2>nul

echo.
echo aProxy installed at: %BIN_DIR%\aproxy.exe
echo %PATH% | findstr /i /c:"%BIN_DIR%" >nul
if errorlevel 1 (
    echo NOTE: %BIN_DIR% is not in PATH. Add it to use the aproxy command directly:
    echo   setx PATH "%%PATH%%;%BIN_DIR%"
)
echo Next: configure the upstream first ^(a fresh install has no base_url, so a plain start fails^), then start:
echo   aproxy config set base_url ^<upstream-url^>
echo   aproxy config set api_key ^<key^>
echo   aproxy start    ^(or full path "%BIN_DIR%\aproxy.exe" start^)
echo Status: aproxy status    Upgrade: aproxy install
endlocal
exit /b 0

:legacy_asset_unavailable
set "BOOTSTRAP_ERROR_VALUE=!ARCH!"
call :bootstrap_error "djAuMS54IOayoeacieWPkeW4g+i/meenjeaetuaehO+8iHswfe+8ieeahOeJiOacrO+8jOayoeacieWuieijheS7u+S9leS4nOilv+OAgg=="
goto :staging_failed

:cannot_run
set "BOOTSTRAP_ERROR_VALUE=!ASSET!"
call :bootstrap_error "5LiL6L2955qEIGFwcm94eSDlnKjov5nlj7DmnLrlmajkuIrov5DooYzkuI3kuobvvIh7MH3vvInvvIzmsqHmnInlronoo4Xku7vkvZXkuJzopb/jgII="
:staging_failed
rd /s /q "!TMP_DIR!" 2>nul
exit /b 1

:bootstrap_error
rem UTF-8 message template in base64; keep the substitution out of the PowerShell command.
powershell -NoProfile -Command "$text=[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('%~1')) -f $env:BOOTSTRAP_ERROR_VALUE; $before=[Console]::OutputEncoding; try { [Console]::OutputEncoding=[Text.Encoding]::UTF8; [Console]::Error.WriteLine($text) } finally { [Console]::OutputEncoding=$before }"
exit /b
