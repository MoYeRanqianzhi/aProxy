# aProxy 引导安装脚本（Windows，PowerShell 5.1 / pwsh 7+）。
#
# 职责 = bootstrap 首装：从 GitHub Releases 下载二进制与 skill 文档，落位到
# $APROXY_HOME（默认 ~/.aproxy）。已安装则不重复安装——装机后的升级一律
# `aproxy install` 自管（本脚本指路）。
#
# 用法：
#   irm https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/scripts/install.ps1 | iex
#   或本地执行：pwsh -File scripts/install.ps1 [-Version <tag>] [-Pre] [-NoSkills] [-NoAgentSkills]
#   irm | iex 无法传参，用环境变量代替：
#     $env:APROXY_PRE = "1"; irm https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/scripts/install.ps1 | iex
#
# 选版规则（未指定 -Version 时）：
#   1. 只认符合项目版本号文法的 tag：vX.Y.Z 或 vX.Y.Z-(alpha|beta|rc).N（同仓库的
#      format-v* 是另一条发版线；v0.1.0-alpha.12t3 这类历史测试 tag 按 semver 会排在
#      alpha.17 之上，必须排除），并跳过 draft；
#   2. 默认取最新的稳定版（非 prerelease，按版本号取最大）；
#   3. 仓库里一个 v* 稳定版都没有时回退到版本号最大的 v* 预发布并打印说明（v0.1.0 起仓库里
#      已有稳定版，这一条只是兜底）；
#   4. -Pre（或 APROXY_PRE=1）：取版本号最大的 v* release，预发布也可（与 `aproxy install
#      --pre` 同一规则：按版本号而非创建时间，补丁版晚于预发布发布时也不会装到更低版本）。
#
# 环境变量：
#   APROXY_HOME       根目录（默认 ~\.aproxy）——bin/skills/run 全目录的根；空或只含空白
#                     视为未设，否则必须是绝对路径
#   APROXY_NO_PATH=1    跳过 PATH 配置（等效 -NoPath）
#   APROXY_NO_SKILLS=1  跳过 skill 文档（等效 -NoSkills）
#   APROXY_NO_AGENT_SKILLS=1  不往 agent 目录写指路 skill（等效 -NoAgentSkills）
#   APROXY_PRE=1      等效 -Pre
#   APROXY_DL_PROXY   下载代理（等效 -DownloadProxy；仅本次，与上游请求代理完全无关）
#
# 编码：UTF-8 无 BOM，且不能加 BOM。`irm | iex` 会把 BOM 解码成 U+FEFF 字符，这个字符
# 排在 param() 块之前，param 块随之失效，PowerShell 5.1 与 7 都会解析报错（2026-10-04
# 用 text/plain; charset=utf-8 响应实测）。代价：Windows PowerShell 5.1 用 -File 本地
# 运行时按系统 ANSI 码页解码中文而解析失败——本地运行请用 pwsh -File 或 install.cmd。

param(
    [string]$Version = "",      # 指定 tag（Releases 页上的版本号，形如 vX.Y.Z 或 vX.Y.Z-alpha.N）；空 = 按上面的选版规则
    [switch]$NoPath,            # 不配置当前用户的 PATH
    [switch]$NoSkills,          # 跳过 skill 文档下载
    [string]$DownloadProxy = "", # 下载代理（仅本次；与上游请求代理完全无关）
    [switch]$Pre,               # 允许安装预发布（取版本号最大的 v* release）
    [switch]$NoAgentSkills      # 不把极简的指路 skill aproxy/SKILL.md 复制到 ~/.agents/skills/ 与 Claude Code 的 skills 目录；完整 skill 照常落位
)

# 主体全部放进函数：`irm | iex` 在用户自己的会话里执行，顶层 exit 会直接关掉
# 用户的 PowerShell 窗口，顶层设置的 $ErrorActionPreference 也会泄漏到会话里。
# 函数内用 return/throw 收场，$ErrorActionPreference 随函数作用域结束自动还原。
function Install-AProxy {
    param([string]$Version, [bool]$NoPath, [bool]$NoSkills, [string]$DownloadProxy, [bool]$Pre, [bool]$NoAgentSkills)

    $ErrorActionPreference = "Stop"
    # Windows PowerShell 5.1 在较老的系统上默认只启用 TLS 1.0/1.1，访问 GitHub 会
    # 握手失败。只在「显式列出了协议且不含 TLS 1.2」时追加 Tls12（-bor，不覆盖其它
    # 协议）；值为 0 表示 SystemDefault（由系统决定，现代系统已含 1.2/1.3），不动它。
    $tls12 = 3072
    $proto = [int][Net.ServicePointManager]::SecurityProtocol
    if ($proto -ne 0 -and -not ($proto -band $tls12)) {
        [Net.ServicePointManager]::SecurityProtocol = $proto -bor $tls12
    }
    # 输出统一 UTF-8：中文提示在重定向/管道场景不再按系统 OEM 码页转码乱码
    # （与 aproxy 进程入口的 SetConsoleOutputCP(65001) 同款语义）
    [Console]::OutputEncoding = [System.Text.Encoding]::UTF8

    $Repo = "MoYeRanqianzhi/aProxy"
    # aProxy 主目录（永久兼容契约 C1，与 aproxy 二进制同一规则；规则不一致，脚本装进去的
    # 目录就不是二进制认的 home）：
    # - APROXY_HOME 为空或只含空白视为未设，用 <用户目录>\.aproxy。用户目录取 USERPROFILE，
    #   为空时取系统记录的用户目录，与二进制一致（$HOME 跟着 USERPROFILE，USERPROFILE 为空时
    #   它也是空的）。
    # - 否则原样使用（不 trim），必须是绝对路径：盘符加 :\ 或 :/，或者 \\ 开头（UNC），不是就
    #   报错、什么都不装——相对路径会随工作目录变成不同的目录。不单用 [IO.Path]::IsPathRooted：
    #   \foo（当前盘的根下）与 C:foo（C 盘的当前目录下）它也算有根，这两种都随当前目录变。
    if ([string]::IsNullOrWhiteSpace($env:APROXY_HOME)) {
        $userDir = if ($env:USERPROFILE) { $env:USERPROFILE } else { [Environment]::GetFolderPath('UserProfile') }
        $Home_ = Join-Path $userDir ".aproxy"
    } elseif ($env:APROXY_HOME -match '^([A-Za-z]:[\\/]|[\\/]{2})') {
        $Home_ = $env:APROXY_HOME
    } else {
        throw "APROXY_HOME 必须是绝对路径，现在是 `"$($env:APROXY_HOME)`"：相对路径会随工作目录变成不同的目录。改成绝对路径，或者删掉这个环境变量（默认 <用户目录>\.aproxy）。什么都没有安装。"
    }
    $BinDir = Join-Path $Home_ "bin"
    $SkillsDir = Join-Path $Home_ "skills"
    $TmpDir = Join-Path $Home_ "install\bootstrap"

    function Get-ReleaseTag([bool]$AllowPre) {
        # 取一整页（上限 100）自己过滤：/releases/latest 可能指向 format-v*，列表首项
        # 也不可靠（按创建时间排，并列时次序偶然）。
        $headers = @{ "User-Agent" = "aproxy-install-script" }
        try {
            $raw = @(Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases?per_page=100" -Headers $headers)
        } catch {
            throw "无法获取 release 列表（网络不可达或 GitHub API 限流）: $_"
        }
        # JSON 顶层是数组：PowerShell 7 会把整个数组当作单个对象输出（5.1 则逐项展开），
        # 逐层展平后两个版本得到同样的 release 对象列表
        $all = @(foreach ($r in $raw) { foreach ($i in @($r)) { $i } })
        # 只留符合项目版本号文法且非 draft 的条目（排除 format-v* 与历史测试 tag）
        $grammar = '^v(\d+)\.(\d+)\.(\d+)(?:-(alpha|beta|rc)\.(\d+))?$'
        $cands = @($all | Where-Object { $_.tag_name -and -not $_.draft -and $_.tag_name -match $grammar })
        if ($cands.Count -eq 0) { throw "仓库里没有可安装的 v* release" }
        # 版本号排序键（定宽字符串，字典序 = 版本序）：主.次.补 → 预发布档位（alpha 0 /
        # beta 1 / rc 2 / 正式版 3，正式版高于同号的任何预发布）→ 预发布序号
        $semverKey = {
            $m = [regex]::Match($_.tag_name, $grammar)
            $rank = switch ($m.Groups[4].Value) { 'alpha' { 0 } 'beta' { 1 } 'rc' { 2 } default { 3 } }
            $n = if ($m.Groups[5].Success) { [long]$m.Groups[5].Value } else { 0 }
            '{0:D10}.{1:D10}.{2:D10}.{3}.{4:D10}' -f [long]$m.Groups[1].Value, [long]$m.Groups[2].Value, [long]$m.Groups[3].Value, $rank, $n
        }
        if ($AllowPre) {
            return ($cands | Sort-Object $semverKey -Descending | Select-Object -First 1).tag_name
        }

        # 稳定版：prerelease 标志为 false 且 tag 没有预发布后缀，两个信号都满足才算
        # （任一处标成预发布都不当稳定版装给默认用户）
        $stable = @($cands | Where-Object { -not $_.prerelease -and $_.tag_name -notmatch '-' })
        if ($stable.Count -gt 0) {
            return ($stable | Sort-Object $semverKey -Descending | Select-Object -First 1).tag_name
        }
        $pres = @($cands | Sort-Object $semverKey -Descending)
        Write-Host "说明: 仓库暂无 v* 稳定版，回退到版本号最大的预发布 $($pres[0].tag_name)（正式版发布后默认装稳定版）"
        return $pres[0].tag_name
    }

    function Get-File([string]$Url, [string]$Out) {
        if ($DownloadProxy) {
            Invoke-WebRequest -Uri $Url -OutFile $Out -Proxy $DownloadProxy -UserAgent "aproxy-install-script"
        } else {
            Invoke-WebRequest -Uri $Url -OutFile $Out -UserAgent "aproxy-install-script"
        }
    }

    function Test-Sha256([string]$File, [string]$ShaFile) {
        # 校验文件格式：<hash>  <filename>（sha256sum 语义）；下载时目标文件名
        # 与校验文件记录名一致
        $expected = (Get-Content $ShaFile -Raw).Split(" ")[0].Trim().ToLower()
        $actual = (Get-FileHash $File -Algorithm SHA256).Hash.ToLower()
        if ($expected -ne $actual) { throw "SHA256 校验失败: $File`n  期望 $expected`n  实际 $actual" }
    }

    # ---- 已安装检测：装机后的升级归 install 管，本脚本只做首装 ----
    $exePath = Join-Path $BinDir "aproxy.exe"
    if (Test-Path $exePath) {
        Write-Host "aProxy 已安装于 $exePath，本脚本不做覆盖。"
        Write-Host "升级请使用: aproxy install"
        return
    }

    # ---- 解析版本与平台资产 ----
    if ($Version) {
        # tag 会拼进下载 URL，限定字符集
        if ($Version -notmatch '^[A-Za-z0-9._-]+$') { throw "非法的 tag: $Version" }
        $tag = $Version
    } else {
        $tag = Get-ReleaseTag $Pre
    }
    Write-Host "安装 aProxy $tag"

    # 本脚本不探测 AVX2（保守拉 baseline）；指令集变体选择由 `aproxy install` 做
    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    # 0.1.x 也使用未加前缀的 baseline 名称；早期 tag 可能没有为这个架构发布文件。
    $asset = switch ($arch) {
        'AMD64' { 'aproxy-x86_64-pc-windows-msvc.exe' }
        'x86'   { 'aproxy-i686-pc-windows-msvc.exe' }
        'ARM64' { 'aproxy-aarch64-pc-windows-msvc.exe' }
        default { throw "无法识别这台机器的处理器架构（$arch），没有安装任何东西。" }
    }
    $base = "https://github.com/$Repo/releases/download/$tag"

    # home 里会有明文密钥、日志与落盘的请求内容，只让属主访问：新建它时换上不继承上级的
    # 显式 ACL——当前用户、SYSTEM、Administrators 各自完全控制，子项继承。已有的 home 留给
    # aproxy 自己处理（它往里写东西时会收紧属于本用户而权限过宽的 home）。
    # 账户用 SID 写，不用名字：名字随系统语言变
    if (-not (Test-Path $Home_)) {
        New-Item -ItemType Directory -Force $Home_ | Out-Null
        $me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        $grants = foreach ($sid in @($me, 'S-1-5-18', 'S-1-5-32-544')) { "*${sid}:(OI)(CI)F" }
        & icacls.exe $Home_ /inheritance:r /grant:r @grants | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "无法设置 $Home_ 的访问权限（icacls 退出码 $LASTEXITCODE）" }
    }
    New-Item -ItemType Directory -Force $BinDir, $SkillsDir, $TmpDir | Out-Null

    try {
        # ---- 下载二进制 + 校验 + 落位 ----
        Write-Host "下载二进制 $asset ..."
        $binTmp = Join-Path $TmpDir "aproxy.exe"
        $shaTmp = Join-Path $TmpDir "aproxy.exe.sha256"
        try {
            Get-File "$base/$asset" $binTmp
        } catch {
            if ($tag -like 'v0.1.*' -and $_.Exception.Response -and [int]$_.Exception.Response.StatusCode -eq 404) {
                throw "v0.1.x 没有发布这种架构（$arch）的版本，没有安装任何东西。"
            }
            throw
        }
        Get-File "$base/$asset.sha256" $shaTmp
        Test-Sha256 $binTmp $shaTmp
        # 校验摘要不代表本机能加载这个镜像；自检成功才允许进入 bin。
        try {
            & $binTmp --version 2>$null | Out-Null
            $runnable = $LASTEXITCODE -eq 0
        } catch {
            $runnable = $false
        }
        if (-not $runnable) { throw "下载的 aproxy 在这台机器上运行不了（$asset），没有安装任何东西。" }
        Move-Item $binTmp $exePath -Force

        # 入口兜底脚本（aproxy.bat）不在这里写：本脚本只做首装，`aproxy install` 每次
        # 交换二进制之前都会自己写好它——只有交换期间 aproxy.exe 才可能短暂缺席

        # ---- skill 文档（非强制：失败不影响安装）----
        $skillsPublished = $false
        if (-not $NoSkills) {
            try {
                Write-Host "下载 skill 文档 aproxy-skills.zip ..."
                $zipTmp = Join-Path $TmpDir "aproxy-skills.zip"
                $zipSha = Join-Path $TmpDir "aproxy-skills.zip.sha256"
                Get-File "$base/aproxy-skills.zip" $zipTmp
                Get-File "$base/aproxy-skills.zip.sha256" $zipSha
                Test-Sha256 $zipTmp $zipSha
                Expand-Archive $zipTmp $SkillsDir -Force
                $skillsPublished = $true
                Write-Host "skill 文档已就位 $SkillsDir"
            } catch {
                Write-Host "skill 文档下载失败（不影响安装，可稍后用 aproxy install --skills-only 重试）: $_"
            }
        }
    } finally {
        # 成功与失败都清暂存目录，不留残骸
        Remove-Item $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }

    Write-Host ""
    Write-Host "aProxy 已安装: $exePath"
    $integrationArgs = @('install', '--adopt', '--integrate-only')
    if ($NoPath) { $integrationArgs += '--no-path' }
    if ($NoAgentSkills) { $integrationArgs += '--no-agent-skills' }
    # 没有发布文档时，即使 home 里有旧文件，也不能用它们注册指路 skill。
    if (-not $skillsPublished) { $integrationArgs += '--no-skills' }
    try {
        & $exePath @integrationArgs
        if ($LASTEXITCODE -ne 0) { throw "exit $LASTEXITCODE" }
    } catch {
        Write-Warning "未能配置用户环境：$_。二进制已安装。"
        if (-not $NoPath) { Write-Host "请手动将 $BinDir 加入当前用户的 PATH，然后打开新终端。" }
    }
    Write-Host "下一步: 先配置上游（新装机没有 base_url，直接启动会失败），再启动："
    Write-Host "  aproxy config set base_url <上游地址>"
    Write-Host "  aproxy config set api_key <密钥>"
    Write-Host "  aproxy start  （或完整路径 `"$exePath`" start）"
    Write-Host "状态: aproxy status    升级: aproxy install"
}

# 环境变量对应 irm | iex 场景（无法传 param）；显式 param 优先
Install-AProxy `
    -Version $Version `
    -NoPath ([bool]($NoPath -or $env:APROXY_NO_PATH -eq "1")) `
    -NoSkills ([bool]($NoSkills -or $env:APROXY_NO_SKILLS -eq "1")) `
    -DownloadProxy $(if ($DownloadProxy) { $DownloadProxy } else { $env:APROXY_DL_PROXY }) `
    -Pre ([bool]($Pre -or $env:APROXY_PRE -eq "1")) `
    -NoAgentSkills ([bool]($NoAgentSkills -or $env:APROXY_NO_AGENT_SKILLS -eq "1"))
