//! npm 通道（默认链第 2 级）：registry 纯 HTTP API——**不依赖用户装 node**
//! （计划定调）。关键机制：跟随 `~/.npmrc` 的 registry 配置——配了
//! npmmirror 的用户自动走镜像，这是「npm 更大概率可用」的机制化落地。
//!
//! 数据流：拉包元数据（各版本的 tarball URL、dist.integrity 或 dist.shasum）→
//! 下载 tgz → tar.gz 解包提取产物（二进制在平台包 `bin/`，skill 在主包）。

use super::issue::Issue;

use super::{Artifact, DownloadCtx, Fetched, download_to};
use std::path::Path;

/// 平台包名（与 npm/aproxy/bin/aproxy.js 的 platformPackage 及组包脚本
/// MAPPINGS 同一规则）。无界面版本在 `@meowo/aproxy-headless-<平台>` 包里，带界面的在
/// `@meowo/aproxy-<平台>` 包里（其中两个 musl 包装的也是无界面的二进制，musl 只有它）。
fn platform_package(ctx: &DownloadCtx) -> String {
    let scope = if ctx.variant == super::super::force::VARIANT_HEADLESS {
        "@meowo/aproxy-headless"
    } else {
        "@meowo/aproxy"
    };
    #[cfg(windows)]
    {
        let arch = match ctx.target {
            t if t.starts_with("x86_64") => "x64",
            t if t.starts_with("i686") => "ia32",
            _ => "arm64",
        };
        format!("{scope}-windows-{arch}")
    }
    #[cfg(target_os = "macos")]
    {
        let arch = if ctx.target.starts_with("x86_64") {
            "x64"
        } else {
            "arm64"
        };
        format!("{scope}-darwin-{arch}")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let arch = if ctx.target.starts_with("x86_64") {
            "x64"
        } else {
            "arm64"
        };
        let libc = if ctx.target.contains("musl") {
            "-musl"
        } else {
            ""
        };
        format!("{scope}-linux-{arch}{libc}")
    }
}

/// 读 ~/.npmrc 的 registry= 行（缺省官方 registry）。逐行扫 `registry=`
/// 前缀（npmrc 是 INI 风格键值，value 可能带引号——strip 引号）。
/// `~` 是 C1 的用户目录（见 `aproxy_ipc::home::user_dir`），npm 自己的 os.homedir() 也是先读
/// USERPROFILE / HOME，两边找的是同一个 .npmrc。
fn registry_from_npmrc() -> String {
    let default = "https://registry.npmjs.org".to_string();
    let Some(path) = aproxy_ipc::home::user_dir().map(|h| h.join(".npmrc")) else {
        return default;
    };
    std::fs::read_to_string(path)
        .ok()
        .and_then(|content| {
            content.lines().find_map(|line| {
                let line = line.trim();
                let value = line.strip_prefix("registry=")?;
                let value = value.trim().trim_matches(['"', '\'']);
                (!value.is_empty()).then(|| value.trim_end_matches('/').to_string())
            })
        })
        .unwrap_or(default)
}

/// registry 元数据：tarball URL、首选的 base64 SHA-512 与旧镜像提供的十六进制 SHA-1。
#[derive(Debug)]
struct TarballMeta {
    url: String,
    integrity_sha512: Option<String>,
    shasum: Option<String>,
}

/// 拉包元数据。`artifact` 决定查主包（skill）还是平台包（二进制）。
async fn fetch_meta(ctx: &DownloadCtx, artifact: Artifact) -> Result<TarballMeta, Issue> {
    let package = match artifact {
        Artifact::Binary => platform_package(ctx),
        Artifact::Skills => "@meowo/aproxy".to_string(),
    };
    let registry = registry_from_npmrc();
    let url = format!("{registry}/{package}");
    let resp = ctx
        .client
        .get(&url)
        .header("Accept", "application/vnd.npm.install-v1+json")
        .send()
        .await
        .map_err(|e| Issue::RegistryRequest {
            registry: registry.to_string(),
            e: e.to_string(),
        })?
        .error_for_status()
        .map_err(|e| Issue::RegistryVersion {
            registry: registry.to_string(),
            e: e.to_string(),
        })?;
    let bytes = super::response_bytes(resp, artifact.budget(super::MAX_ARCHIVE)).await?;
    let meta: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| Issue::RegistryJson { e: e.to_string() })?;
    let version_meta = &meta["versions"][&ctx.version];
    if version_meta.is_null() {
        return Err(Issue::RegistryMissing {
            package: package.to_string(),
            version: ctx.version.to_string(),
            registry: registry.to_string(),
        });
    }
    let tarball = version_meta["dist"]["tarball"]
        .as_str()
        .ok_or(Issue::Tarball)?
        .to_string();
    let integrity = version_meta["dist"]["integrity"].as_str().map(String::from);
    Ok(TarballMeta {
        url: tarball,
        integrity_sha512: integrity,
        shasum: version_meta["dist"]["shasum"].as_str().map(String::from),
    })
}

/// base64 解码（integrity 是 `sha512-<base64>` 格式）。
fn b64_decode(s: &str) -> Result<Vec<u8>, Issue> {
    // 手写 base64：sha2 已有，避免引入 base64 依赖；integrity 字符集
    // 受控（npm registry 生成），非法输入按错误处理
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let vals: Vec<u8> = s
        .bytes()
        .filter(|b| !b" \t\r\n=".contains(b))
        .map(|b| {
            alphabet
                .iter()
                .position(|a| *a == b)
                .map(|p| p as u8)
                .ok_or(Issue::Base64)
        })
        .collect::<Result<_, _>>()?;
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        let mut acc: u32 = 0;
        for (i, v) in chunk.iter().enumerate() {
            acc |= (*v as u32) << (18 - i * 6);
        }
        out.push((acc >> 16) as u8);
        if chunk.len() > 2 {
            out.push((acc >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(acc as u8);
        }
    }
    Ok(out)
}

/// tgz 解包：提取 tgz 内的指定文件（tar.gz 内 `package/<路径>`）到 dest。
fn extract_from_tgz(
    tgz: &Path,
    inner_path: &str,
    dest: &Path,
    artifact: Artifact,
) -> Result<(), Issue> {
    let f = std::fs::File::open(tgz).map_err(|e| Issue::TgzOpen { e: e.to_string() })?;
    let gz = flate2::read::GzDecoder::new(f);
    use std::io::Read;
    let mut archive = tar::Archive::new(super::TarBudget(
        gz.take(artifact.budget(super::MAX_SKILL_TAR)),
    ));
    for entry in archive
        .entries()
        .map_err(|e| Issue::TarRead { e: e.to_string() })?
    {
        let entry = entry.map_err(|e| Issue::TarEntry { e: e.to_string() })?;
        let name = entry
            .path()
            .map_err(|e| Issue::TarPath { e: e.to_string() })?
            .to_string_lossy()
            .to_string();
        // npm tarball 内部统一带 package/ 前缀（组包脚本同款）
        if name == format!("package/{inner_path}") || name == format!("package/{inner_path}/") {
            // **tar 路径穿越防护**：dest 是调用方指定的绝对路径，不拼接
            // entry 内路径——穿越无从谈起
            let limit = artifact.budget(super::MAX_ARCHIVE);
            if entry.size() > limit {
                return Err(Issue::Limit);
            }
            let mut out = std::fs::File::create(dest).map_err(|e| Issue::Create {
                path: dest.display().to_string(),
                e: e.to_string(),
            })?;
            std::io::copy(&mut super::TarBudget(entry.take(limit)), &mut out)
                .map_err(|e| Issue::Extract { e: e.to_string() })?;
            return Ok(());
        }
    }
    Err(Issue::NotInTgz {
        inner_path: inner_path.to_string(),
    })
}

/// 纯函数选版：从主包 `dist-tags` 按通道取版本。
///
/// - Stable：读 `latest`，但**它本身是预发布时视为无稳定版**（返回 None）——
///   0.1.0 之前所有 alpha 都发在 `latest` 上，发布侧改为「预发布发 `next`」
///   之前，稳定通道不能信任 `latest` 一定是正式版。
/// - Pre：`latest` 与 `next` 中 semver 较大者（预发布发 `next`、正式版发
///   `latest`；正式版发出后 `next` 可能停留在更旧的预发布，取大者即对）。
///
/// 不可解析为 semver 的标签值一律忽略（不让来源异常的值参与比较）。
pub fn pick_from_dist_tags(
    dist_tags: &serde_json::Value,
    channel: super::Channel,
) -> Option<String> {
    let parsed = |key: &str| {
        let s = dist_tags[key].as_str()?;
        semver::Version::parse(s).ok().map(|v| (v, s.to_string()))
    };
    match channel {
        super::Channel::Stable => parsed("latest")
            .filter(|(v, _)| v.pre.is_empty())
            .map(|(_, s)| s),
        super::Channel::Pre => match (parsed("latest"), parsed("next")) {
            (Some(a), Some(b)) => Some(if b.0 > a.0 { b.1 } else { a.1 }),
            (a, b) => a.or(b).map(|(_, s)| s),
        },
    }
}

/// 主包 dist-tags 按通道选版（latest 查询的 npm 兜底）：github API 限流/
/// 不可达时，registry 通常可达且跟随 ~/.npmrc 镜像配置。Ok(None) = 通道
/// 内无版本（同 github::latest_version 语义）。
pub async fn latest_version(
    ctx: &DownloadCtx,
    channel: super::Channel,
) -> Result<Option<String>, Issue> {
    // 选版早于 fetch_artifact，也可能向终端转交原始 registry 与请求诊断。
    let result: Result<_, Issue> = async {
        let registry = registry_from_npmrc();
        let url = format!("{registry}/@meowo/aproxy");
        let resp = ctx
            .client
            .get(&url)
            .header("Accept", "application/vnd.npm.install-v1+json")
            .send()
            .await
            .map_err(|e| Issue::RegistryRequest {
                registry: registry.to_string(),
                e: e.to_string(),
            })?
            .error_for_status()
            .map_err(|e| Issue::RegistryMain {
                registry: registry.to_string(),
                e: e.to_string(),
            })?;
        let meta: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| Issue::RegistryJson { e: e.to_string() })?;
        if !meta["dist-tags"].is_object() {
            return Err(Issue::Tags);
        }
        Ok(pick_from_dist_tags(&meta["dist-tags"], channel))
    }
    .await;
    result.map_err(|mut issue| {
        issue.scrub(&super::scrub_url);
        issue
    })
}

/// npm 通道获取：元数据 → 下载 tgz，按可用的摘要校验后再提取产物。
pub async fn fetch(
    ctx: &DownloadCtx,
    artifact: Artifact,
    dest: &Path,
) -> Result<Fetched, crate::install::InstallFailure> {
    let meta = fetch_meta(ctx, artifact).await?;
    let tgz_dest = dest.with_extension("tgz");
    let result = async {
        download_to(&ctx.client, &meta.url, &tgz_dest, artifact).await?;
        // 有 integrity 就必须验它；字段坏了也不能悄悄降级到 SHA-1。
        if let Some(integrity) = &meta.integrity_sha512 {
            let Some(encoded) = integrity.strip_prefix("sha512-") else {
                return Err(Issue::Integrity {
                    integrity: integrity.clone(),
                }
                .into());
            };
            let expected = b64_decode(encoded)?;
            let data = std::fs::read(&tgz_dest).map_err(|e| Issue::TgzRead { e: e.to_string() })?;
            let actual = ring::digest::digest(&ring::digest::SHA512, &data);
            if expected != actual.as_ref() {
                return Err(crate::install::InstallFailure::because(
                    "install_checksum_mismatch",
                    Issue::Sha512.into(),
                ));
            }
        } else if let Some(expected) = &meta.shasum {
            let data = std::fs::read(&tgz_dest).map_err(|e| Issue::TgzRead { e: e.to_string() })?;
            // SHA-1 仅为旧 registry 的文件完整性证据，不是另一份信任锚。
            let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &data);
            let actual: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
            if !expected.eq_ignore_ascii_case(&actual) {
                return Err(crate::install::InstallFailure::because(
                    "install_checksum_mismatch",
                    Issue::Checksum {
                        expected: expected.clone(),
                        actual,
                    }
                    .into(),
                ));
            }
        } else {
            super::warn_unverified(ctx, artifact, "npm");
        }
        // 平台包只提供二进制；skill 从主包提取整个 zip，留给清单解包器核对。
        match artifact {
            Artifact::Binary => {
                let inner = if cfg!(windows) {
                    "bin/aproxy.exe"
                } else {
                    "bin/aproxy"
                };
                extract_from_tgz(&tgz_dest, inner, dest, artifact)?;
            }
            Artifact::Skills => {
                // npm 路径沿用已发布的总包位置，不让旧安装器找不到它。
                let inner = "skills/aproxy-skills.zip";
                extract_from_tgz(&tgz_dest, inner, dest, artifact)?;
            }
        }
        let sum = crate::install::staging::hash_for_install(dest)?;
        Ok(Fetched {
            path: dest.to_path_buf(),
            sha256: sum,
            source: "npm",
        })
    }
    .await;
    let _ = std::fs::remove_file(&tgz_dest);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_package_matches_build_mappings() {
        // platform_package 的 OS 段由编译期平台决定（下载总是当前平台），
        // arch/libc 段由 ctx.target 解析——测试只断言 target 驱动的部分，
        // 跨平台编译均成立
        let mk_variant = |target: &'static str, variant: &'static str| {
            platform_package(&DownloadCtx {
                client: reqwest::Client::new(),
                version: "x".into(),
                target,
                variant,
                cpu_suffix: "",
            })
        };
        let mk = |target: &'static str| mk_variant(target, crate::install::force::VARIANT_DESKTOP);
        // arch 段随 target 前缀变化，与 OS 段无关
        assert_eq!(mk("x86_64-foo"), mk("x86_64-bar"));
        assert_ne!(mk("x86_64-foo"), mk("aarch64-foo"));
        // musl 判定只来自 target 字符串
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            assert!(mk("x86_64-unknown-linux-musl").ends_with("-musl"));
            assert!(!mk("x86_64-unknown-linux-gnu").ends_with("-musl"));
        }
        // 完整形态：@meowo/aproxy-<os>-<arch>[libc]；无界面版本是 @meowo/aproxy-headless-…
        assert!(mk("x86_64-any").starts_with("@meowo/aproxy-"));
        assert!(!mk("x86_64-any").starts_with("@meowo/aproxy-headless-"));
        let headless = mk_variant("x86_64-any", crate::install::force::VARIANT_HEADLESS);
        assert_eq!(
            headless,
            mk("x86_64-any").replacen("@meowo/aproxy-", "@meowo/aproxy-headless-", 1)
        );
    }

    #[test]
    fn dist_tags_channel_selection() {
        use super::super::Channel;
        use serde_json::json;
        // 现状：alpha 发在 latest 上——stable 通道视为无稳定版，pre 取它
        let tags = json!({"latest": "0.1.0-alpha.17"});
        assert_eq!(pick_from_dist_tags(&tags, Channel::Stable), None);
        assert_eq!(
            pick_from_dist_tags(&tags, Channel::Pre).as_deref(),
            Some("0.1.0-alpha.17")
        );
        // 正式版后：latest=正式、next=更新的预发布
        let tags = json!({"latest": "0.1.0", "next": "0.2.0-alpha.1"});
        assert_eq!(
            pick_from_dist_tags(&tags, Channel::Stable).as_deref(),
            Some("0.1.0")
        );
        assert_eq!(
            pick_from_dist_tags(&tags, Channel::Pre).as_deref(),
            Some("0.2.0-alpha.1")
        );
        // next 停在旧预发布：pre 取大者 = 正式版
        let tags = json!({"latest": "0.1.1", "next": "0.1.0-rc.2"});
        assert_eq!(
            pick_from_dist_tags(&tags, Channel::Pre).as_deref(),
            Some("0.1.1")
        );
        // 只有 next / 非法值被忽略
        let tags = json!({"next": "0.2.0-alpha.1", "latest": "not-semver"});
        assert_eq!(pick_from_dist_tags(&tags, Channel::Stable), None);
        assert_eq!(
            pick_from_dist_tags(&tags, Channel::Pre).as_deref(),
            Some("0.2.0-alpha.1")
        );
        assert_eq!(pick_from_dist_tags(&json!({}), Channel::Pre), None);
    }

    #[test]
    fn b64_decode_known_vector() {
        // base64("sha512 test") 手算向量
        assert_eq!(b64_decode("c2hhNTEyIHRlc3Q=").unwrap(), b"sha512 test");
        assert!(b64_decode("!!!").is_err());
    }

    #[test]
    fn npmrc_registry_following() {
        // 无 ~/.npmrc 或缺 registry 行 → 官方默认（函数依赖真实 home，
        // 单测只验格式合法性）
        let registry = registry_from_npmrc();
        assert!(registry.starts_with("https://") || registry.starts_with("http://"));
    }
}
