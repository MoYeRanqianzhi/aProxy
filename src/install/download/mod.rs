//! install 下载链条：按**有序链条**逐级尝试获取产物（二进制/skill），
//! 第一级成功即用。默认链 github → npm → cargo-binstall → cargo。
//!
//! - settings `download_chain` 配置后**完全按数组执行**（严格数组语义，
//!   与 config_dirs 的自动补默认相反），文档提醒链条写全。
//! - url 模板通道（可选）：占位符 `{version}/{asset}/{target}/{variant}`
//!   由通用填充器替换——具体 CDN 域名绝不硬编码进二进制（用户定调），
//!   jsDelivr 等常见 CDN 只在文档/skill 中作为可填示例提及。`{variant}` 是
//!   指令集档的后缀（`-v3` 或空），不是 desktop / headless；后者体现在
//!   `{asset}` 的文件名里。
//! - 变体（desktop / headless）：每个渠道都按 [`DownloadCtx::variant`] 取对应的
//!   产物——GitHub 资产与 binstall 地址用 `aproxy-headless-` 前缀，npm 用
//!   `@meowo/aproxy-headless-<平台>` 包，cargo 编译加 `--no-default-features`。
//! - GitHub 要求发布资产的 `.sha256`；npm 先验 registry 的 `dist.integrity`（SHA-512），
//!   缺失时用 `dist.shasum`（SHA-1）。URL 模板与 cargo-binstall 比对取得的 `.sha256`；
//!   npm 两种摘要均缺失或这两个通道没有取得 sidecar 时，记录未独立校验后继续。
//!   cargo(build) 信任 crates.io 提供的源码并本地编译；落位前仍会试跑二进制的 `--version`。
//! - **下载代理与请求代理绝对分离**（用户定调）：`settings.download_proxy`
//!   与 CLI --download-proxy 仅管 install 下载，config.toml 的 `proxy`
//!   是上游请求转发。两者都未配置时 reqwest 自然回退环境变量。

pub mod crates;
pub mod github;
pub mod npmpkg;

#[path = "../../i18n/download.rs"]
pub mod issue;
use issue::Issue;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// 产物类型：二进制与 skill 各自独立跑链（skill 支线并行，失败不影响安装）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Artifact {
    /// 平台二进制：带界面的 `aproxy-<target>[-v3][.exe]`，无界面的
    /// `aproxy-headless-<target>[-v3][.exe]`
    Binary,
    /// skill 总包 `aproxy-skills.zip`（第 8 步接线）
    Skills,
}

/// 校验文件只需一行摘要与资产名，保留少量空白余量。
const MAX_CHECKSUM: u64 = 4096;
use super::skills::archive::MAX_ARCHIVE;

impl Artifact {
    /// 文档响应的限额不施加给二进制、二进制元数据或其容器。
    fn budget(self, skill_limit: u64) -> u64 {
        if self == Self::Skills {
            skill_limit
        } else {
            u64::MAX
        }
    }
    /// GitHub Release 资产名（发布资产命名用户定调：文件名不带版本号，
    /// 版本由 release tag 承载；无界面版本加 `headless-`，用户 2026-10-11 定）。
    /// `variant` 是 desktop / headless，`cpu_suffix` 是指令集档的后缀（`-v3` 或空）。
    ///
    /// 命名规则只有这一处：发布清单的生成与核对（examples/release-manifest.rs）也调用它，
    /// 在别的平台上给 Windows 产物起名，所以 `.exe` 按目标三元组判断，不按本机平台。已发布的
    /// 二进制按自己的这份规则找资产，规则改不得。
    pub fn asset_name(self, target: &str, variant: &str, cpu_suffix: &str) -> String {
        match self {
            Artifact::Binary => {
                let exe = if target.contains("-windows-") {
                    ".exe"
                } else {
                    ""
                };
                let headless = if variant == super::force::VARIANT_HEADLESS {
                    "headless-"
                } else {
                    ""
                };
                format!("aproxy-{headless}{target}{cpu_suffix}{exe}")
            }
            Artifact::Skills => "aproxy-skills.zip".to_string(),
        }
    }
}

/// 链条步骤（settings `download_chain` 数组元素 + 内置默认链）。
/// serde 手写（计划定调的用户友好写法）：渠道名为裸字符串
/// （"github"/"npm"/"cargo-binstall"/"cargo"），url 模板为对象
/// `{"url": "https://…/{version}/{asset}"}`——derive 的 externally-tagged
/// 形式会强迫 url 变体写成 `{"url": {"url": …}}`，不符直觉。
#[derive(Debug, Clone, PartialEq)]
pub enum ChainStep {
    /// GitHub Releases 直下 + .sha256 强校验（国外最优；国内常需下载代理）
    Github,
    /// npm registry（跟随 ~/.npmrc 的 registry——配了 npmmirror 自动走镜像；
    /// 不依赖用户装 node，registry 纯 HTTP API）
    Npm,
    /// cargo-binstall 约定（读 .crate 的 binstall 模板；多数模板仍指向
    /// GitHub——国内常退化为 github 链，失败无害链条继续；对 skill 不可用）
    Binstall,
    /// crates.io 拉 .crate 本地编译（跟随 ~/.cargo source replacement；
    /// 需 Rust 工具链，置链尾）
    Cargo,
    /// url 模板通道：{version}/{asset}/{target}/{variant} 占位符。
    /// 校验弱档：能拼出 <asset>.sha256 则验，否则提示未校验后接受。
    Url { url: String },
}

#[derive(Deserialize)]
#[serde(untagged)]
#[serde(rename = "Raw")]
enum RawStep {
    Name(String),
    Url { url: String },
}

impl RawStep {
    fn resolve(self) -> Result<ChainStep, aproxy_ipc::i18n::diagnostic::Reason> {
        match self {
            Self::Url { url } => Ok(ChainStep::Url { url }),
            Self::Name(name) => match name.as_str() {
                "github" => Ok(ChainStep::Github),
                "npm" => Ok(ChainStep::Npm),
                "cargo-binstall" => Ok(ChainStep::Binstall),
                "cargo" => Ok(ChainStep::Cargo),
                _ => {
                    Err(aproxy_ipc::i18n::diagnostic::Reason::UnknownDownloadSource { other: name })
                }
            },
        }
    }
}

// serde 的错误对程序固定为英文；设置检查保留同一个有类型的原因，在终端选择语言。
impl<'de> Deserialize<'de> for ChainStep {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        RawStep::deserialize(d)?
            .resolve()
            .map_err(serde::de::Error::custom)
    }
}

/// 按输入顺序解析设置里的渠道；第一个错误就是公开诊断，后续步骤不掩盖它。
pub(crate) fn settings_chain(
    value: &serde_json::Value,
) -> Result<Vec<ChainStep>, aproxy_ipc::i18n::diagnostic::Reason> {
    let opaque = |e: serde_json::Error| aproxy_ipc::i18n::diagnostic::Reason::Verbatim {
        text: e.to_string(),
    };
    let Some(steps) = value.as_array() else {
        return serde_json::from_value(value.clone()).map_err(opaque);
    };
    steps
        .iter()
        .map(|v| {
            serde_json::from_value::<RawStep>(v.clone())
                .map_err(opaque)?
                .resolve()
        })
        .collect()
}

impl Serialize for ChainStep {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            ChainStep::Github => s.serialize_str("github"),
            ChainStep::Npm => s.serialize_str("npm"),
            ChainStep::Binstall => s.serialize_str("cargo-binstall"),
            ChainStep::Cargo => s.serialize_str("cargo"),
            ChainStep::Url { url } => {
                use serde::ser::SerializeStruct;
                let mut st = s.serialize_struct("ChainStepUrl", 1)?;
                st.serialize_field("url", url)?;
                st.end()
            }
        }
    }
}

impl ChainStep {
    pub fn name(&self) -> &'static str {
        match self {
            ChainStep::Github => "github",
            ChainStep::Npm => "npm",
            ChainStep::Binstall => "cargo-binstall",
            ChainStep::Cargo => "cargo",
            ChainStep::Url { .. } => "url",
        }
    }
}

// ---------------------------------------------------------------------------
// 更新通道与选版策略（latest 解析的单一真相源：github/npm 两个查询入口与
// CLI 的「是否需要安装」决策都以这里为准）
// ---------------------------------------------------------------------------

/// 更新通道：`latest` 在哪个版本集合里取最大。
///
/// 为什么要通道：正式版发布后，semver 规则下 `0.2.0-alpha.1 > 0.1.0`——若
/// latest 不区分预发布，稳定版用户一次 `aproxy install` 就会被带到 alpha。
/// 二进制内置的选版逻辑随版本发出就收不回，所以「默认只取稳定版」必须
/// 内置在二进制里，而不能指望发布侧标签永远打对。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// 只在正式版（无预发布后缀且 GitHub 未标 prerelease）中取最大
    Stable,
    /// 在全部 `v*` 版本（含正式版）中取最大——预发布测试者的通道
    Pre,
}

impl Channel {
    /// 本次生效通道：显式 `--pre` → Pre；否则跟随当前运行版本——当前是
    /// 预发布（alpha 测试者）默认 Pre，当前是正式版默认 Stable。跟随当前
    /// 版本的理由：alpha 用户在 0.1.0 正式版之前仓库里没有任何稳定版，
    /// 默认 Stable 会让他们永远「无可升级」；正式版用户则绝不应被动升到
    /// 预发布。没有 `--stable` 反向开关：预发布用户想回正式版时显式指定
    /// 版本号即可（降级防呆会要求 --allow-downgrade，这是有意的确认）。
    pub fn resolve(pre_flag: bool, current: &semver::Version) -> Self {
        if pre_flag || !current.pre.is_empty() {
            Channel::Pre
        } else {
            Channel::Stable
        }
    }

    /// 用户可见的通道名（提示文案用）
    pub fn label(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Pre => "pre",
        }
    }
}

/// `latest` 解析后的处置决策（纯函数输出，CLI 据此打印与分派）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LatestDecision {
    /// 有比当前更新的版本：安装它
    Install(String),
    /// 通道内最大版本不高于当前：已是最新，不重装（滚动重启全部实例的
    /// 代价不该为「什么都没变」付出）。携带候选版本供提示
    UpToDate(String),
    /// 通道内一个版本都没有（典型：0.1.0 正式版之前仓库里没有任何稳定版，
    /// 而用户在 stable 通道）：保持现状，**绝不偷偷改装预发布**——是否
    /// 接受预发布是用户的显式选择（--pre）
    NoneInChannel,
}

/// latest 决策：`candidate` 为通道内选出的最大版本（None = 通道为空）。
/// 候选解析失败时原样交给安装（后续 semver 校验会给出明确错误，而不是
/// 在这里静默吞掉一个来源异常的版本号）。
pub fn decide_latest(current: &semver::Version, candidate: Option<&str>) -> LatestDecision {
    let Some(c) = candidate else {
        return LatestDecision::NoneInChannel;
    };
    match semver::Version::parse(c) {
        Ok(v) if v <= *current => LatestDecision::UpToDate(c.to_string()),
        _ => LatestDecision::Install(c.to_string()),
    }
}

/// 降级防呆：目标版本按 semver 低于当前 → 拒绝（`allow_downgrade` 放行）。
/// semver 预发布排序是关键：`0.1.0-alpha.17 < 0.1.0`（正式版高于同号预发布），
/// `0.2.0-alpha.1 > 0.1.0`（预发布高于更低号的正式版——这正是 latest 必须
/// 分通道的原因，防呆本身挡不住它）。版本下限先于降级判断，`allow_downgrade`
/// 越不过它（见 [`super::INSTALL_FLOOR`]）。返回解析后的目标版本。
pub fn check_downgrade(
    target: &str,
    current: &semver::Version,
    allow_downgrade: bool,
) -> Result<semver::Version, crate::install::InstallFailure> {
    let t = semver::Version::parse(target).map_err(|e| Issue::Semver {
        target: target.to_string(),
        e: e.to_string(),
    })?;
    super::install_floor(&t)
        .map_err(|e| super::InstallFailure::because("install_below_floor", e.into()))?;
    if t < *current && !allow_downgrade {
        return Err(Issue::Downgrade {
            target: target.to_string(),
            current: current.to_string(),
        }
        .into());
    }
    Ok(t)
}

/// 内置默认链（download_chain 未配置时）。
pub fn default_chain() -> Vec<ChainStep> {
    vec![
        ChainStep::Github,
        ChainStep::Npm,
        ChainStep::Binstall,
        ChainStep::Cargo,
    ]
}

/// 生效链条：settings.download_chain（严格数组，不补默认）或内置默认链。
pub fn effective_chain(settings: &crate::settings::Settings) -> Vec<ChainStep> {
    settings
        .download_chain
        .clone()
        .unwrap_or_else(default_chain)
}

/// 下载上下文：target 三元组（构建时烙进二进制）、变体、指令集档、HTTP 客户端
/// （含下载代理装配）。
pub struct DownloadCtx {
    pub client: reqwest::Client,
    pub version: String,
    pub target: &'static str,
    /// 要装的变体：[`VARIANT_DESKTOP`](super::force::VARIANT_DESKTOP) 或
    /// [`VARIANT_HEADLESS`](super::force::VARIANT_HEADLESS)。[`DownloadCtx::build`] 取正在
    /// 运行的这个二进制的变体（升级保持原变体），调用方按 `--variant` 与本机情况改写
    pub variant: &'static str,
    /// 指令集档的资产名后缀：`-v3` 或空。自动选档同时看本机 CPU 和目标是否发布 v3 档
    pub cpu_suffix: &'static str,
}

/// 本机 CPU 是否优先选 x86-64-v3 档（发布的 -v3 产物以 `-C target-cpu=x86-64-v3` 构建）：
/// 支持 AVX2 就优先。普通在线安装另按目标判断是否发布了该档，强制安装查发布清单。AVX2 检测只在 x86 目标上
/// 可用（aarch64 等目标上 is_x86_feature_detected! 编译不过——CI unix job 曾因此全红），
/// 其余目标恒为 false。
pub fn prefers_x86_64_v3() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::arch::is_x86_feature_detected!("avx2")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        false
    }
}

/// 发布 x86-64-v3 档产物的目标：只有 x86_64 的 Windows、linux-gnu 与 macOS（release.yml 的构建
/// 矩阵）。别的 x86 目标（i686 Windows、musl）只有基线档，CPU 支持 AVX2 也
/// 不能去取 `-v3`：普通在线安装按名字找资产，取不到就 404、落到后面的渠道。强制安装读发布
/// 清单，清单里没有 v3 档就自己退回基线档（`Manifest::select`），用不着这一条。
fn publishes_v3(target: &str) -> bool {
    matches!(
        target,
        "x86_64-pc-windows-msvc" | "x86_64-unknown-linux-gnu" | "x86_64-apple-darwin"
    )
}

impl DownloadCtx {
    /// 组装：target 取构建三元组；变体取正在运行的这个二进制的；指令集档按运行时检测
    /// （见 [`prefers_x86_64_v3`]，只在发布 v3 档的目标上选它，见 [`publishes_v3`]；`--cpu`
    /// 手动覆盖，取值 `x86-64-v3` | `baseline`）；代理按 download_proxy（显式）→ 环境变量
    /// （reqwest 默认）两级。
    pub fn build(
        version: &str,
        download_proxy: Option<&str>,
        cpu_override: Option<&str>,
    ) -> Result<Self, Issue> {
        let cpu_suffix = match cpu_override {
            Some("x86-64-v3") => "-v3",
            Some("baseline") => "",
            Some(other) => {
                return Err(Issue::Cpu {
                    other: other.to_string(),
                });
            }
            None if prefers_x86_64_v3() && publishes_v3(runtime_target()) => "-v3",
            None => "",
        };
        let mut builder = reqwest::Client::builder()
            .user_agent(format!("aproxy-install/{version}"))
            // 超时防网络挂死：连接 15s（不可达的渠道快速放弃进入下一级），
            // 整体 120s（大文件慢链宽容）——skill 支线 join 的预算以此兜底
            .connect_timeout(std::time::Duration::from_secs(15))
            .timeout(std::time::Duration::from_secs(120));
        if let Some(proxy) = download_proxy {
            // 代理 URL 可能内嵌凭据（user:pass@host）——错误信息打码（计划
            // 定调：与 config --show 的 base_url 同一口径）
            let p = reqwest::Proxy::all(proxy).map_err(|_| Issue::Proxy)?;
            builder = builder.proxy(p);
        }
        let client = builder
            .build()
            .map_err(|e| Issue::Client { e: e.to_string() })?;
        Ok(Self {
            client,
            version: version.to_string(),
            target: runtime_target(),
            variant: if cfg!(feature = "desktop") {
                super::force::VARIANT_DESKTOP
            } else {
                super::force::VARIANT_HEADLESS
            },
            cpu_suffix,
        })
    }

    /// 本平台二进制的资产名（变体与指令集档取自本上下文）。
    pub fn binary_asset(&self) -> String {
        Artifact::Binary.asset_name(self.target, self.variant, self.cpu_suffix)
    }

    /// url 模板填充：{version}/{asset}/{target}/{variant} 占位符替换（`{variant}` 填
    /// 指令集档的后缀，见模块文档）。
    pub fn fill_template(&self, template: &str, artifact: Artifact) -> String {
        let asset = artifact.asset_name(self.target, self.variant, self.cpu_suffix);
        template
            .replace("{version}", &self.version)
            .replace("{asset}", &asset)
            .replace("{target}", self.target)
            .replace("{variant}", self.cpu_suffix)
    }

    /// 同一版本、同一目标的无界面版本：带界面的版本在本机跑不起来时改装它。
    pub fn headless(&self) -> DownloadCtx {
        DownloadCtx {
            client: self.client.clone(),
            version: self.version.clone(),
            target: self.target,
            variant: super::force::VARIANT_HEADLESS,
            cpu_suffix: self.cpu_suffix,
        }
    }

    /// 普通在线安装依次尝试的产物，第一个就是本上下文：下载之后在本机执行 `--version`
    /// 自证，跑不起来就换下一个。次序与强制安装相同（`force::fallbacks`）：
    /// - 没写 `--variant`（`explicit_variant` 为 false）的带界面版本，换同一目标的 headless：
    ///   缺 WebKitGTK 等系统库时带界面的版本连 `--version` 都起不来，代理与命令行在 headless
    ///   里完全一样；
    /// - linux-gnu 再换 musl 的 headless 基线产物（[`DownloadCtx::musl_fallback`]）；musl 没有
    ///   带界面的版本，所以写明了 `--variant desktop` 的一个都不换。
    ///
    /// 跑不跑得起来只看下载下来的二进制自己，不预先猜本机缺什么：系统要求属于目标版本的构建，
    /// 会随以后的发布变化。
    pub fn attempts(self, explicit_variant: bool) -> Vec<DownloadCtx> {
        let implicit = !explicit_variant;
        let headless =
            (self.variant == super::force::VARIANT_DESKTOP && implicit).then(|| self.headless());
        let musl = if self.variant == super::force::VARIANT_HEADLESS || implicit {
            self.musl_fallback()
        } else {
            None
        };
        let mut out = vec![self];
        out.extend(headless);
        out.extend(musl);
        out
    }

    /// linux-gnu 产物的 musl 回退：gnu 产物按构建机的 glibc 链接，老发行版
    /// 试跑即失败——musl 静态产物无 glibc 要求，任何 linux 可跑。musl 只发布
    /// 无界面的 baseline 产物，回退时恒为 headless、baseline。
    pub fn musl_fallback(&self) -> Option<DownloadCtx> {
        let musl = match self.target {
            "x86_64-unknown-linux-gnu" => "x86_64-unknown-linux-musl",
            "aarch64-unknown-linux-gnu" => "aarch64-unknown-linux-musl",
            _ => return None,
        };
        Some(DownloadCtx {
            client: self.client.clone(),
            version: self.version.clone(),
            target: musl,
            variant: super::force::VARIANT_HEADLESS,
            cpu_suffix: "",
        })
    }
}

/// 一级通道的获取结果：产物已落盘 dest + 完整性信息。
#[derive(Debug)]
pub struct Fetched {
    pub path: PathBuf,
    /// sha256（强校验通道为产物实测值；url 模板弱档无校验文件时也是实测值）
    pub sha256: String,
    pub source: &'static str,
}

/// crate 与 npm 除文档还带源码、包头和填充；限制整个解压流而不只限制挑中的条目。
const MAX_SKILL_TAR: u64 = 64 << 20;

/// 超出预算返回错误而非伪造 EOF（tar 在条目边界把 EOF 视为正常结束）。
struct TarBudget<R>(std::io::Take<R>);
impl<R: std::io::Read> std::io::Read for TarBudget<R> {
    /// 到达预算时仅探测一个字节，以区分恰好读完与还有后续数据。
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.0.limit() == 0 && !buf.is_empty() && self.0.get_mut().read(&mut [0])? != 0 {
            return Err(std::io::Error::other(
                crate::install::skills::issue::Issue::TarLimit,
            ));
        }
        self.0.read(buf)
    }
}

/// 下载 URL 到文件（流式落盘，不整载内存）。
async fn download_to(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    artifact: Artifact,
) -> Result<(), Issue> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| Issue::Request { e: e.to_string() })?;
    if !resp.status().is_success() {
        return Err(Issue::Http {
            status: resp.status().to_string(),
        });
    }
    save_download(resp, dest, artifact.budget(MAX_ARCHIVE)).await
}

/// 直接把响应体写入目标，按字节而不是分块数上报进度；写盘失败不发送完成通知。
async fn save_download(resp: reqwest::Response, dest: &Path, limit: u64) -> Result<(), Issue> {
    let file = std::fs::File::create(dest).map_err(|e| Issue::Create {
        path: dest.display().to_string(),
        e: e.to_string(),
    })?;
    receive(resp, file, limit, true).await
}
/// 元数据与校验响应也逐块过限额，不能先整载再量长度。
async fn response_bytes(resp: reqwest::Response, limit: u64) -> Result<Vec<u8>, Issue> {
    let mut buf = Vec::new();
    receive(resp, &mut buf, limit, false).await?;
    Ok(buf)
}
/// 声明长度可提前拒绝，但即使没有声明也必须在写当前块之前检查累计字节。
async fn receive(
    resp: reqwest::Response,
    mut file: impl std::io::Write,
    limit: u64,
    progress: bool,
) -> Result<(), Issue> {
    let total = resp.content_length().or_else(|| {
        resp.headers()
            .get(reqwest::header::CONTENT_LENGTH)?
            .to_str()
            .ok()?
            .parse()
            .ok()
    });
    if total.is_some_and(|n| n > limit) {
        return Err(Issue::Limit);
    }
    let mut bytes = 0;
    let mut last = std::time::Instant::now();
    let mut stream = resp;
    while let Some(chunk) = stream
        .chunk()
        .await
        .map_err(|e| Issue::Interrupted { e: e.to_string() })?
    {
        if chunk.len() as u64 > limit - bytes {
            return Err(Issue::Limit);
        }
        file.write_all(&chunk)
            .map_err(|e| Issue::Write { e: e.to_string() })?;
        bytes += chunk.len() as u64;
        if progress && last.elapsed() >= std::time::Duration::from_millis(100) {
            let _ = super::state::OBSERVER.try_with(|o| (o.progress)(bytes, total));
            last = std::time::Instant::now();
        }
    }
    file.flush()
        .map_err(|e| Issue::Flush { e: e.to_string() })?;
    if progress {
        let _ = super::state::OBSERVER.try_with(|o| (o.progress)(bytes, total));
    }
    Ok(())
}

/// 文件的 sha256 十六进制（与 staging::sha256_hex 同算法，此为字节版）。
pub fn sha256_bytes(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 运行时检测本平台的 target 三元组（与构建矩阵 11 变体命名对齐）。
/// musl 判定取编译期 cfg：分发二进制的 target 在构建时固定，产物自证。
pub fn runtime_target() -> &'static str {
    #[cfg(all(windows, target_env = "msvc"))]
    {
        #[cfg(target_arch = "x86_64")]
        return "x86_64-pc-windows-msvc";
        #[cfg(target_arch = "x86")]
        return "i686-pc-windows-msvc";
        #[cfg(target_arch = "aarch64")]
        return "aarch64-pc-windows-msvc";
    }
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    {
        #[cfg(target_arch = "x86_64")]
        return "x86_64-unknown-linux-musl";
        #[cfg(target_arch = "aarch64")]
        return "aarch64-unknown-linux-musl";
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        #[cfg(target_arch = "x86_64")]
        return "x86_64-unknown-linux-gnu";
        #[cfg(target_arch = "aarch64")]
        return "aarch64-unknown-linux-gnu";
    }
    #[cfg(target_os = "macos")]
    {
        #[cfg(target_arch = "x86_64")]
        return "x86_64-apple-darwin";
        #[cfg(target_arch = "aarch64")]
        return "aarch64-apple-darwin";
    }
    #[cfg(not(any(
        all(windows, target_env = "msvc"),
        all(target_os = "linux", any(target_env = "musl", target_env = "gnu")),
        target_os = "macos"
    )))]
    {
        // 兜底：未识别平台（如 linux-gnu 之外的 unix 变体）——链条仍可尝试
        "unknown-target"
    }
}

/// 按链条顺序获取产物。每级**通道内重试 3 次**（计划定调），全失败 →
/// Err 汇总各级错误（status=failed 语义由调用方处理——skill 失败不影响
/// 安装成功）。
pub async fn fetch_artifact(
    ctx: &DownloadCtx,
    chain: &[ChainStep],
    artifact: Artifact,
    dest_dir: &Path,
) -> Result<Fetched, super::InstallFailure> {
    crate::fsx::create_dir_all(dest_dir).map_err(|e| Issue::Directory { e: e.to_string() })?;
    let asset = artifact.asset_name(ctx.target, ctx.variant, ctx.cpu_suffix);
    let mut errors = Vec::new();
    let mut missing_only = !chain.is_empty();
    let mut checksum = false;
    for step in chain {
        for attempt in 0..3 {
            let dest = dest_dir.join(format!(
                "{asset}.{}",
                if attempt == 0 {
                    "dl".to_string()
                } else {
                    format!("dl{attempt}")
                }
            ));
            let r = match step {
                ChainStep::Github => github::fetch(ctx, artifact, &dest).await,
                ChainStep::Npm => npmpkg::fetch(ctx, artifact, &dest).await,
                ChainStep::Binstall => crates::fetch(ctx, artifact, &dest).await,
                ChainStep::Cargo => crates::fetch_build(ctx, artifact, &dest)
                    .await
                    .map_err(Into::into),
                ChainStep::Url { url } => fetch_url_template(ctx, url, artifact, &dest).await,
            };
            match r {
                Ok(fetched) => {
                    // 原子改名：dl → 最终名（半截文件绝不冒充成品）；
                    // unix 下载产物必须补可执行位（GitHub 裸下载不带 755，
                    // 缺位会让后续 --version 自证直接 Permission denied）
                    let final_dest = dest_dir.join(&asset);
                    std::fs::rename(&dest, &final_dest)
                        .map_err(|e| Issue::Publish { e: e.to_string() })?;
                    crate::install::staging::ensure_executable(&final_dest);
                    return Ok(Fetched {
                        path: final_dest,
                        ..fetched
                    });
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&dest);
                    missing_only &= e.code == "install_version_not_found";
                    checksum |= e.code == "install_checksum_mismatch";
                    if attempt == 2 {
                        errors.push((step.name().to_owned(), e.into_cause()));
                        break;
                    }
                }
            }
        }
    }
    // 镜像缺少一个产物不等于这个版本不存在；只有各次失败都确认版本缺失才报未找到。
    let code = if checksum {
        "install_checksum_mismatch"
    } else if missing_only {
        "install_version_not_found"
    } else {
        "install_download_failed"
    };
    let mut cause = super::reason::Cause::Sources {
        asset,
        failures: errors,
    };
    // 记下可重译的原因之前去掉整个地址：URL 的 userinfo、路径或查询都可能含凭据。
    cause.scrub_download_urls(&scrub_url);
    Err(super::InstallFailure::because(code, cause))
}

fn scrub_url(value: &mut String) {
    static URL: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)[a-z][a-z0-9+.\-]*://\S+").unwrap());
    if let std::borrow::Cow::Owned(s) = URL.replace_all(value, "[URL redacted]") {
        *value = s;
    }
}

/// URL 模板通道下载产物，有校验文件时比对；否则记录未独立校验。
async fn fetch_url_template(
    ctx: &DownloadCtx,
    template: &str,
    artifact: Artifact,
    dest: &Path,
) -> Result<Fetched, super::InstallFailure> {
    let url = ctx.fill_template(template, artifact);
    download_to(&ctx.client, &url, dest, artifact).await?;
    let sum = optional_sha256(ctx, &url, artifact, dest, "url").await?;
    Ok(Fetched {
        path: dest.to_path_buf(),
        sha256: sum,
        source: "url",
    })
}

/// URL 模板与 binstall 的校验文件都不是所有发布都提供；缺失可以继续，不匹配不行。
async fn optional_sha256(
    ctx: &DownloadCtx,
    url: &str,
    artifact: Artifact,
    dest: &Path,
    source: &str,
) -> Result<String, super::InstallFailure> {
    let sum = crate::install::staging::hash_for_install(dest)?;
    match ctx
        .client
        .get(format!("{url}.sha256"))
        .send()
        .await
        .ok()
        .filter(|r| r.status().is_success())
    {
        Some(resp) => {
            let body = response_bytes(resp, artifact.budget(MAX_CHECKSUM)).await?;
            let expected = String::from_utf8_lossy(&body);
            let expected = expected
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_lowercase();
            if expected != sum {
                let _ = std::fs::remove_file(dest);
                return Err(super::InstallFailure::because(
                    "install_checksum_mismatch",
                    Issue::Checksum {
                        expected: expected.to_string(),
                        actual: sum.to_string(),
                    }
                    .into(),
                ));
            }
        }
        None => warn_unverified(ctx, artifact, source),
    }
    Ok(sum)
}

/// URL 模板、cargo-binstall 取不到 `.sha256`，或 npm 的元数据两种摘要都没有时调用：产物照装，
/// 但没有一份独立于下载内容本身的摘要可比，日志如实说明来源（`source` 取渠道名）。
fn warn_unverified(ctx: &DownloadCtx, artifact: Artifact, source: &str) {
    let asset = artifact.asset_name(ctx.target, ctx.variant, ctx.cpu_suffix);
    tracing::warn!(
        asset,
        source,
        "the download source published no checksum for this artifact; it was installed without independent verification"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_step_serde_roundtrip() {
        // 渠道名 kebab-case
        let s: ChainStep = serde_json::from_str("\"cargo-binstall\"").unwrap();
        assert_eq!(s, ChainStep::Binstall);
        let s: ChainStep = serde_json::from_str("\"github\"").unwrap();
        assert_eq!(s, ChainStep::Github);
        // url 模板对象
        let s: ChainStep =
            serde_json::from_str(r#"{"url": "https://mirror.example/{version}/{asset}"}"#).unwrap();
        assert_eq!(
            s,
            ChainStep::Url {
                url: "https://mirror.example/{version}/{asset}".into()
            }
        );
        // settings 往返
        let json = serde_json::to_string(&ChainStep::Npm).unwrap();
        assert_eq!(json, "\"npm\"");
    }

    #[test]
    fn effective_chain_strict_semantics() {
        // 未配置 = 默认链
        assert_eq!(
            effective_chain(&crate::settings::Settings::default()),
            default_chain()
        );
        // 配置后严格按数组——写少了就少跑，绝不追加默认项
        let s = crate::settings::Settings {
            download_chain: Some(vec![ChainStep::Github]),
            ..crate::settings::Settings::default()
        };
        assert_eq!(effective_chain(&s), vec![ChainStep::Github]);
    }

    #[test]
    fn asset_names_and_template_fill() {
        // .exe 后缀按目标三元组定，与本机平台无关（发布清单要在别的平台上给 Windows 产物起名）
        let exe = ".exe";
        assert_eq!(
            Artifact::Binary.asset_name("x86_64-unknown-linux-gnu", "desktop", "-v3"),
            "aproxy-x86_64-unknown-linux-gnu-v3"
        );
        assert_eq!(
            Artifact::Binary.asset_name("x86_64-apple-darwin", "desktop", "-v3"),
            "aproxy-x86_64-apple-darwin-v3"
        );
        assert_eq!(
            Artifact::Binary.asset_name("x86_64-apple-darwin", "headless", "-v3"),
            "aproxy-headless-x86_64-apple-darwin-v3"
        );
        assert_eq!(
            Artifact::Binary.asset_name("aarch64-apple-darwin", "headless", ""),
            "aproxy-headless-aarch64-apple-darwin"
        );
        assert_eq!(
            Artifact::Binary.asset_name("i686-pc-windows-msvc", "headless", ""),
            "aproxy-headless-i686-pc-windows-msvc.exe"
        );
        let ctx = DownloadCtx {
            client: reqwest::Client::new(),
            version: "0.1.0-alpha.9".into(),
            target: "x86_64-pc-windows-msvc",
            variant: crate::install::force::VARIANT_DESKTOP,
            cpu_suffix: "-v3",
        };
        assert_eq!(
            ctx.binary_asset(),
            format!("aproxy-x86_64-pc-windows-msvc-v3{exe}")
        );
        assert_eq!(
            ctx.fill_template(
                "https://m/{version}/{asset}/{target}/{variant}",
                Artifact::Binary
            ),
            format!(
                "https://m/0.1.0-alpha.9/aproxy-x86_64-pc-windows-msvc-v3{exe}/x86_64-pc-windows-msvc/-v3"
            )
        );
        // 无界面版本：资产名带 headless-，`{variant}` 仍是指令集档的后缀
        let headless = ctx.headless();
        assert_eq!(
            headless.binary_asset(),
            format!("aproxy-headless-x86_64-pc-windows-msvc-v3{exe}")
        );
        assert_eq!(
            headless.fill_template("https://m/{asset}/{variant}", Artifact::Binary),
            format!("https://m/aproxy-headless-x86_64-pc-windows-msvc-v3{exe}/-v3")
        );
        // skill 总包与变体无关
        assert_eq!(
            Artifact::Skills.asset_name(ctx.target, ctx.variant, ctx.cpu_suffix),
            "aproxy-skills.zip"
        );
    }

    #[test]
    fn musl_fallback_is_headless_baseline() {
        let ctx = DownloadCtx {
            client: reqwest::Client::new(),
            version: "0.2.0".into(),
            target: "x86_64-unknown-linux-gnu",
            variant: crate::install::force::VARIANT_DESKTOP,
            cpu_suffix: "-v3",
        };
        let musl = ctx.musl_fallback().unwrap();
        assert_eq!(musl.target, "x86_64-unknown-linux-musl");
        assert_eq!(musl.variant, crate::install::force::VARIANT_HEADLESS);
        assert_eq!(musl.cpu_suffix, "");
        // 不是 linux-gnu 的目标没有 musl 回退
        let windows = DownloadCtx {
            target: "x86_64-pc-windows-msvc",
            ..ctx.headless()
        };
        assert!(windows.musl_fallback().is_none());
    }

    /// 普通在线安装依次尝试的产物（与强制安装的 force::fallbacks 同一条规则）：没写
    /// --variant 的带界面版本先换同目标的 headless，linux-gnu 再换 musl 的 headless 基线；
    /// 写明了 desktop 的一个都不换；headless 只在 linux-gnu 上换 musl
    #[test]
    fn attempts_follow_the_variant_rule() {
        use crate::install::force::{VARIANT_DESKTOP, VARIANT_HEADLESS};
        let ctx = |target: &'static str, variant: &'static str| DownloadCtx {
            client: reqwest::Client::new(),
            version: "0.2.0".into(),
            target,
            variant,
            // 固定 CPU 偏好为 v3，不让测试机的指令集决定期望的资产名。
            cpu_suffix: if publishes_v3(target) { "-v3" } else { "" },
        };
        let names = |attempts: Vec<DownloadCtx>| {
            attempts
                .iter()
                .map(DownloadCtx::binary_asset)
                .collect::<Vec<_>>()
        };
        let gnu = "x86_64-unknown-linux-gnu";
        assert_eq!(
            names(ctx(gnu, VARIANT_DESKTOP).attempts(false)),
            [
                "aproxy-x86_64-unknown-linux-gnu-v3",
                "aproxy-headless-x86_64-unknown-linux-gnu-v3",
                "aproxy-headless-x86_64-unknown-linux-musl",
            ]
        );
        assert_eq!(
            names(ctx(gnu, VARIANT_DESKTOP).attempts(true)),
            ["aproxy-x86_64-unknown-linux-gnu-v3"]
        );
        for explicit in [false, true] {
            assert_eq!(
                names(ctx(gnu, VARIANT_HEADLESS).attempts(explicit)),
                [
                    "aproxy-headless-x86_64-unknown-linux-gnu-v3",
                    "aproxy-headless-x86_64-unknown-linux-musl",
                ]
            );
        }
        for (target, desktop, headless) in [
            (
                "x86_64-pc-windows-msvc",
                "aproxy-x86_64-pc-windows-msvc-v3.exe",
                "aproxy-headless-x86_64-pc-windows-msvc-v3.exe",
            ),
            (
                "x86_64-apple-darwin",
                "aproxy-x86_64-apple-darwin-v3",
                "aproxy-headless-x86_64-apple-darwin-v3",
            ),
            (
                "aarch64-apple-darwin",
                "aproxy-aarch64-apple-darwin",
                "aproxy-headless-aarch64-apple-darwin",
            ),
        ] {
            assert_eq!(
                names(ctx(target, VARIANT_DESKTOP).attempts(false)),
                [desktop, headless]
            );
            assert_eq!(
                names(ctx(target, VARIANT_DESKTOP).attempts(true)),
                [desktop]
            );
            for explicit in [false, true] {
                assert_eq!(
                    names(ctx(target, VARIANT_HEADLESS).attempts(explicit)),
                    [headless]
                );
            }
        }
    }

    /// 只有发布了 v3 档的目标才会按 CPU 选 `-v3`
    #[test]
    fn v3_is_only_picked_where_it_is_published() {
        assert!(publishes_v3("x86_64-pc-windows-msvc"));
        assert!(publishes_v3("x86_64-unknown-linux-gnu"));
        assert!(publishes_v3("x86_64-apple-darwin"));
        for target in [
            "aarch64-apple-darwin",
            "i686-pc-windows-msvc",
            "x86_64-unknown-linux-musl",
            "aarch64-unknown-linux-gnu",
            "aarch64-pc-windows-msvc",
        ] {
            assert!(!publishes_v3(target), "{target}");
        }
    }

    fn v(s: &str) -> semver::Version {
        semver::Version::parse(s).unwrap()
    }

    #[test]
    fn channel_defaults_follow_current_version() {
        // 当前是预发布（alpha 测试者）→ 默认 pre；正式版 → 默认 stable
        assert_eq!(Channel::resolve(false, &v("0.1.0-alpha.17")), Channel::Pre);
        assert_eq!(Channel::resolve(false, &v("0.1.0")), Channel::Stable);
        // 显式 --pre 总是 pre
        assert_eq!(Channel::resolve(true, &v("0.1.0")), Channel::Pre);
        assert_eq!(Channel::resolve(true, &v("0.2.0-rc.1")), Channel::Pre);
    }

    #[test]
    fn semver_prerelease_ordering_and_downgrade_guard() {
        // 正式版高于同号预发布：alpha 用户升 0.2.0 不是降级
        assert!(v("0.2.0") > v("0.2.0-alpha.17"));
        assert!(check_downgrade("0.2.0", &v("0.2.0-alpha.17"), false).is_ok());
        // 预发布按数字段比较：alpha.9 < alpha.10（不是字典序）
        assert!(v("0.2.0-alpha.10") > v("0.2.0-alpha.9"));
        // 0.3.0-alpha.1 > 0.2.0：防呆放行它（不算降级）——稳定版用户不被带
        // 到 alpha 只能靠通道过滤，见 github/npm 的 pick 测试
        assert!(v("0.3.0-alpha.1") > v("0.2.0"));
        assert!(check_downgrade("0.3.0-alpha.1", &v("0.2.0"), false).is_ok());
        // 真降级：拒绝，--allow-downgrade 放行
        let err = check_downgrade("0.2.0-alpha.17", &v("0.2.0"), false).unwrap_err();
        assert!(err.message.contains("--allow-downgrade"), "{err}");
        assert!(check_downgrade("0.2.0-alpha.17", &v("0.2.0"), true).is_ok());
        // 低于 0.2.0 的下限：--allow-downgrade 也放不过去
        let err = check_downgrade("0.1.0", &v("0.2.0"), true).unwrap_err();
        assert_eq!(err.code, "install_below_floor");
        assert!(err.message.contains("0.1.x"), "{err}");
        // 非法版本号：明确报错（不是 panic）
        assert!(check_downgrade("latest-ish", &v("0.2.0"), true).is_err());
    }

    #[test]
    fn latest_decision_matrix() {
        let cur = v("0.1.0");
        assert_eq!(
            decide_latest(&cur, Some("0.1.1")),
            LatestDecision::Install("0.1.1".into())
        );
        // 同版本/更低版本：已是最新（不重装、不触发降级报错）
        assert_eq!(
            decide_latest(&cur, Some("0.1.0")),
            LatestDecision::UpToDate("0.1.0".into())
        );
        assert_eq!(
            decide_latest(&v("0.2.0-alpha.3"), Some("0.2.0-alpha.2")),
            LatestDecision::UpToDate("0.2.0-alpha.2".into())
        );
        // 通道为空：保持现状
        assert_eq!(decide_latest(&cur, None), LatestDecision::NoneInChannel);
        // 来源异常的版本号不静默吞掉：交给后续 semver 校验报错
        assert_eq!(
            decide_latest(&cur, Some("garbage")),
            LatestDecision::Install("garbage".into())
        );
    }

    /// 超出的分块不能先写到目标；有长度头时连第一块也不用接收。
    #[tokio::test]
    async fn download_budget_precedes_write() {
        for declared in [false, true] {
            let mut response = http::Response::builder();
            if declared {
                response = response.header("content-length", 4);
            }
            let body = reqwest::Body::wrap_stream(futures_util::stream::iter(
                [b"ab", b"cd"].map(|b| Ok::<_, std::io::Error>(bytes::Bytes::from_static(b))),
            ));
            let mut out = Vec::new();
            let err = receive(response.body(body).unwrap().into(), &mut out, 3, false)
                .await
                .unwrap_err();
            assert!(matches!(err, Issue::Limit));
            assert_eq!(out, if declared { &b""[..] } else { b"ab" });
        }
        assert_eq!(Artifact::Binary.budget(MAX_ARCHIVE), u64::MAX);
    }
    /// 内存中的 HTTP 响应与真实响应走同一个落盘循环；不连网也能核对最后的字节数。
    #[tokio::test]
    async fn completed_download_reports_bytes_with_or_without_a_total() {
        use crate::install::state::{OBSERVER, Observer};
        tokio::task_local! { static SAMPLE: std::cell::Cell<Option<(u64,Option<u64>)>>; }
        for total in [Some(3u64), None] {
            let dir = tempfile::tempdir().unwrap();
            let mut response = http::Response::builder();
            if let Some(n) = total {
                response = response.header("content-length", n);
            }
            // 流式 body 不自带长度：无 Content-Length 时不替服务器猜一个总量。
            let body =
                reqwest::Body::wrap_stream(futures_util::stream::iter([Ok::<_, std::io::Error>(
                    bytes::Bytes::from_static(b"abc"),
                )]));
            let resp = reqwest::Response::from(response.body(body).unwrap());
            let observer = Observer {
                id: (0, 0),
                state: |_| {},
                progress: |bytes, total| SAMPLE.with(|s| s.set(Some((bytes, total)))),
            };
            SAMPLE
                .scope(std::cell::Cell::new(None), async {
                    OBSERVER
                        .scope(observer, save_download(resp, &dir.path().join("asset"), 3))
                        .await
                        .unwrap();
                    assert_eq!(SAMPLE.with(|s| s.get()), Some((3, total)));
                })
                .await;
        }
    }

    #[tokio::test]
    async fn binary_download_failure_redacts_urls_in_messages_and_state() {
        use crate::install::state::{self, InstallSource, InstallState};
        let ctx = DownloadCtx {
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            version: "0.2.0".into(),
            target: runtime_target(),
            variant: crate::install::force::VARIANT_HEADLESS,
            cpu_suffix: "",
        };
        let bound = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = bound.local_addr().unwrap();
        drop(bound);
        let secret = "fixture_private_query_token";
        let chain = [ChainStep::Url {
            url: format!("http://{addr}/{{asset}}?key={secret}"),
        }];
        let home = tempfile::tempdir().unwrap();
        let error = fetch_artifact(&ctx, &chain, Artifact::Binary, home.path())
            .await
            .unwrap_err();
        assert_eq!(error.code, "install_download_failed");
        let mut install = state::create_new_in(
            home.path(),
            InstallState::new_marking("0.2.0", InstallSource::Url),
        )
        .unwrap();
        state::fail_in(home.path(), &mut install, &error);
        let state = std::fs::read_to_string(state::state_path_in(home.path())).unwrap();
        for msg in [error.message, state] {
            assert!(!msg.contains(secret), "{msg}");
            assert!(msg.contains("[URL redacted]"), "{msg}");
        }
    }

    #[tokio::test]
    async fn chain_all_fail_reports_every_level() {
        let ctx = DownloadCtx {
            client: reqwest::Client::new(),
            version: "x".into(),
            target: "x86_64-pc-windows-msvc",
            variant: crate::install::force::VARIANT_DESKTOP,
            cpu_suffix: "",
        };
        // 两个 URL 模板都指向本地关闭的端口，不访问发布源，也能验证错误汇总。
        let dir = tempfile::tempdir().unwrap();
        let chain = vec![
            ChainStep::Url {
                url: "http://127.0.0.1:9/{version}/{asset}".into(),
            },
            ChainStep::Url {
                url: "http://127.0.0.1:9/v2/{asset}".into(),
            },
        ];
        let err = fetch_artifact(&ctx, &chain, Artifact::Binary, dir.path())
            .await
            .unwrap_err();
        assert_eq!(err.code, "install_download_failed");
        let super::super::reason::Cause::Sources { failures, .. } = err.into_cause() else {
            panic!("expected source failures")
        };
        assert_eq!(
            failures
                .iter()
                .map(|(source, _)| source.as_str())
                .collect::<Vec<_>>(),
            ["url", "url"]
        );
    }
}
