#!/usr/bin/env bash
# npm 渠道组包与发布。
#
# 结构（esbuild/rollup 同款多平台包模式）：主包只含 JS 转发器；9 个平台子包各携带一份对应
# 平台二进制，经 optionalDependencies 的 os/cpu/libc 字段由 npm 自动按平台装配——全程
# registry 内分发，无二次下载。
#
# 四组包，组名是第一个参数：
#   （省略）  @meowo/aproxy：带桌面界面的 aproxy（资产 aproxy-<target>）。musl 没有带界面版，
#             这一组的两个 musl 平台包装的是无界面的 musl 二进制（资产 aproxy-headless-<musl
#             target>），Alpine 上 npm i -g @meowo/aproxy 照样能用
#   headless  @meowo/aproxy-headless：无界面的 aproxy（资产 aproxy-headless-<target>），给服务器
#             与缺 WebKitGTK 的 Linux。两组的主包都提供 aproxy 命令，只能装其中一个
#   format    @meowo/aproxy-format：官方示例 format 二进制（独立发版链 release-format.yml）
#   tui       @meowo/aproxy-tui：终端看板插件（独立发版链 release-tui.yml）
#
# 用法：
#   CI 模式（build 矩阵 artifact 已合并到 ./artifacts/，版本取 tag，或 RELEASE_VERSION）：
#     bash npm/build-and-publish.sh [headless|format|tui] [--dry-run]
#   本地模式（从 GitHub Release 拉资产组包，首发/补发用）：
#     RELEASE_TAG=tui-v0.1.0 bash npm/build-and-publish.sh tui [--dry-run]
#
# 认证：设置 NPM_TOKEN 环境变量走 token（trusted publishing 绑定前的首发期）；
# 不设置时依赖 setup-node 的 OIDC（npmjs.com 绑定 Trusted Publisher 后）。
# 本地首发也可以先用 npm login 登录。
#
# 包名/仓库/版本约定：trusted publishing 校验 package.json 的 repository
# 与 OIDC claims 精确匹配（大小写敏感）——改仓库名时必须同步此处模板。
#
# dist-tag：预发布（版本含 -alpha/-beta/-rc）发 next，稳定版发 latest，规则
# 见下方 npm_dist_tag()。首个稳定版发布后，`npm i -g @meowo/aproxy` 只会装到
# 稳定版；想用预发布须显式 `npm i -g @meowo/aproxy@next`。
#
# 可重跑：每个包发布前先查询该版本是否已在 registry 上，已存在就跳过（见
# npm_version_exists()）。CI 的 publish job 中途失败后可以直接 re-run，不会在
# 第一个已发布的包处报 403 退出；查询本身失败则硬失败，不会误当「未发布」。

set -euo pipefail

# npm dist-tag 选择。与 .github/workflows/release.yml、release-format.yml、release-tui.yml 中
# softprops/action-gh-release 的 prerelease 表达式是同一条规则：tag 含
# -alpha/-beta/-rc 即预发布（GitHub 标 prerelease ↔ npm 发 next），否则为
# 稳定版（npm 发 latest；GitHub 仅主程序可成为 Latest）。改动任一处必须同步其余各处。
# GitHub 表达式的 contains() 不区分大小写，这里先转小写再匹配，保持一致。
# 无论哪种都显式传 --tag：npm 11 对预发布版本不给 --tag 会直接拒发。
npm_dist_tag() {
  case "$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')" in
    *-alpha* | *-beta* | *-rc*) echo next ;;
    *) echo latest ;;
  esac
}

# 判断 <包>@<精确版本> 是否已在 registry 上：已存在返回 0，未发布返回 1。
# npm view 的三种结果：版本存在时输出该版本号；包存在但没有这个版本时输出为空、
# 退出码 0；包本身从未发布时报 E404、退出码非 0。其余失败（网络、认证、
# registry 故障）直接终止脚本——把查询失败当成「未发布」继续 publish，会在
# 已发布的版本上撞 403，或掩盖真正的问题。
# --prefer-online：跳过本地缓存的 packument，避免刚发布的版本被旧缓存判为不存在。
npm_version_exists() {
  local pkg="$1" ver="$2" out errfile
  errfile=$(mktemp)
  if out=$(npm view "${pkg}@${ver}" version --prefer-online 2>"$errfile"); then
    rm -f "$errfile"
    [ "$out" = "$ver" ] && return 0
    [ -z "$out" ] && return 1
    echo "错误：npm view ${pkg}@${ver} 返回了意外的输出：${out}" >&2
    exit 1
  fi
  if grep -q 'E404' "$errfile"; then
    rm -f "$errfile"
    return 1
  fi
  echo "错误：查询 ${pkg}@${ver} 是否已发布时失败（不是 404，不能当作未发布继续）：" >&2
  cat "$errfile" >&2
  rm -f "$errfile"
  exit 1
}

cd "$(dirname "$0")/.."

# 组名（空 = 带界面的 aproxy 主组）与 --dry-run，顺序不限
GROUP=""
DRY_RUN=""
for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY_RUN="--dry-run" ;;
    headless | format | tui) GROUP="$arg" ;;
    *)
      echo "错误：未知参数 $arg（可用：headless、format、tui、--dry-run）" >&2
      exit 1
      ;;
  esac
done

# 版本来源：本地取 RELEASE_TAG；CI 取 RELEASE_VERSION（.github/scripts/align-version.py 导出，
# 手动演练时 GITHUB_REF_NAME 是分支名，只能靠它），再不然取触发的 tag（剥掉组前缀）。
# format 与 tui 有各自的版本线，不能把宿主的版本写进这两组包。
TAG_PREFIX="v"
if [[ "$GROUP" == format || "$GROUP" == tui ]]; then
  TAG_PREFIX="${GROUP}-v"
fi
VERSION="${GITHUB_REF_NAME:-}"
if [ -n "${RELEASE_TAG:-}" ]; then
  VERSION="${RELEASE_TAG#${TAG_PREFIX}}"
elif [ -n "${RELEASE_VERSION:-}" ]; then
  VERSION="$RELEASE_VERSION"
elif [ -n "$VERSION" ]; then
  VERSION="${VERSION#${TAG_PREFIX}}"
fi
if [ -z "$VERSION" ] || [ "$VERSION" = "master" ] || [ "$VERSION" = "main" ]; then
  echo "错误：CI 外运行必须设 RELEASE_TAG（如 ${TAG_PREFIX}0.1.0）" >&2
  exit 1
fi
if [ "$GROUP" = tui ]; then
  # 独立插件的版本取它自己的 manifest。错传宿主 tag 时，不能把这批文件发到另一版本号。
  tui_version=$(sed -n 's/^version = "\([^"]*\)".*/\1/p' aproxy-tui/Cargo.toml)
  if [ "$VERSION" != "$tui_version" ] || [ "${RELEASE_TAG:-tui-v$VERSION}" != "tui-v$VERSION" ]; then
    echo "错误：需要 tui-v$tui_version，不能用其他发布线的 tag 组包" >&2
    exit 1
  fi
fi

REPO_URL="https://github.com/MoYeRanqianzhi/aProxy"
PKG_SCOPE="@meowo/aproxy"
ASSET_PREFIX="aproxy-"
BIN_NAME="aproxy"
PKG_DESC="Local API proxy with infinite retries for agent workloads"
SUB_DESC="The aProxy binary for SUB_SUFFIX (local API proxy with infinite retries)"
WRAPPER_SRC="npm/aproxy/bin/aproxy.js"
# musl 平台包的资产前缀：带界面的主组没有 musl 产物，装无界面的那一个
MUSL_ASSET_PREFIX="aproxy-headless-"
if [ "$GROUP" = "headless" ]; then
  PKG_SCOPE="@meowo/aproxy-headless"
  ASSET_PREFIX="aproxy-headless-"
  PKG_DESC="Local API proxy with infinite retries for agent workloads (headless build: no desktop window)"
  SUB_DESC="The headless aProxy binary for SUB_SUFFIX (local API proxy with infinite retries, no desktop window)"
fi
if [ "$GROUP" = "format" ]; then
  PKG_SCOPE="@meowo/aproxy-format"
  ASSET_PREFIX="aproxy-format-"
  MUSL_ASSET_PREFIX="aproxy-format-"
  BIN_NAME="aproxy-format"
  PKG_DESC="Official example format program for aProxy (protocol conversion, key rotation, multi-channel aggregation)"
  SUB_DESC="The aProxy format binary for SUB_SUFFIX (protocol conversion, key rotation, multi-channel aggregation)"
fi
if [ "$GROUP" = "tui" ]; then
  PKG_SCOPE="@meowo/aproxy-tui"
  ASSET_PREFIX="aproxy-tui-"
  MUSL_ASSET_PREFIX="$ASSET_PREFIX"
  BIN_NAME="aproxy-tui"
  PKG_DESC="Terminal dashboard for aProxy instances enrolled via startup plugins"
  SUB_DESC="The aProxy terminal dashboard binary for SUB_SUFFIX"
fi

# 子包后缀 : 资产文件名 : os : cpu
# npm 分发固定取 baseline 档（-v3 是 GitHub 资产的安装优化，npm 链不提供）
MAPPINGS=(
  "windows-x64:${ASSET_PREFIX}x86_64-pc-windows-msvc.exe:win32:x64"
  "windows-ia32:${ASSET_PREFIX}i686-pc-windows-msvc.exe:win32:ia32"
  "windows-arm64:${ASSET_PREFIX}aarch64-pc-windows-msvc.exe:win32:arm64"
  "linux-x64:${ASSET_PREFIX}x86_64-unknown-linux-gnu:linux:x64"
  "linux-x64-musl:${MUSL_ASSET_PREFIX}x86_64-unknown-linux-musl:linux:x64"
  "linux-arm64:${ASSET_PREFIX}aarch64-unknown-linux-gnu:linux:arm64"
  "linux-arm64-musl:${MUSL_ASSET_PREFIX}aarch64-unknown-linux-musl:linux:arm64"
  "darwin-arm64:${ASSET_PREFIX}aarch64-apple-darwin:darwin:arm64"
  "darwin-x64:${ASSET_PREFIX}x86_64-apple-darwin:darwin:x64"
)

# 资产就位：CI 从合并的 artifact 目录取；本地从 GitHub Release 下载
ASSET_DIR=""
if [ -n "${RELEASE_TAG:-}" ]; then
  echo "== 下载 Release 资产（${RELEASE_TAG}）"
  # 每次补发用独立下载目录，不能混入旧版本文件，也不能清掉其他发版线的资产。
  ASSET_DIR=$(mktemp -d)
  gh release download "$RELEASE_TAG" -R MoYeRanqianzhi/aProxy -p "${ASSET_PREFIX}*" -D "$ASSET_DIR"
else
  ASSET_DIR="artifacts"
fi

# ---- 平台子包：二进制 + package.json（os/cpu/libc 元数据由 npm 消费）----
for m in "${MAPPINGS[@]}"; do
  IFS=: read -r suffix asset os cpu <<<"$m"
  # TUI 的九个平台包必须来自同一组已校验的发布资产；不运行刚下载的程序。
  if [ "$GROUP" = "tui" ]; then
    # Node 是所有组包环境的公共依赖；不同操作系统预装的校验命令并不相同。
    (cd "$ASSET_DIR" && node -e '
      const fs = require("node:fs"), asset = process.argv[1];
      const hash = require("node:crypto").createHash("sha256").update(fs.readFileSync(asset)).digest("hex");
      if (fs.readFileSync(asset + ".sha256", "ascii").trimEnd() !== hash + "  " + asset) {
        throw new Error("SHA256 mismatch: " + asset);
      }
    ' "$asset")
  fi
  dir="npm/${PKG_SCOPE}-${suffix}"
  mkdir -p "$dir/bin"
  # 包内 bin 名：win32 平台带 .exe（wrapper 按平台查找 <BIN>[.exe]）
  bin_out="$BIN_NAME"
  [ "$os" = "win32" ] && bin_out="${BIN_NAME}.exe"
  cp "$ASSET_DIR/$asset" "$dir/bin/$bin_out"
  chmod +x "$dir/bin/$bin_out" 2>/dev/null || true

  # libc 字段：musl 包声明（npm 据此在 Alpine 等 musl 环境选包）
  libc_json=""
  case "$suffix" in *-musl) libc_json=$',\n  "libc": ["musl"]' ;; esac

  cat >"$dir/package.json" <<EOF
{
  "name": "${PKG_SCOPE}-${suffix}",
  "version": "${VERSION}",
  "description": "${SUB_DESC/SUB_SUFFIX/${suffix}}",
  "license": "MIT",
  "repository": {
    "type": "git",
    "url": "git+${REPO_URL}.git"
  },
  "os": ["${os}"],
  "cpu": ["${cpu}"]${libc_json},
  "files": ["bin/"]
}
EOF
  echo "   组包 ${dir}"
done

# ---- 主包：转发器 + README + optionalDependencies 全平台清单 ----
main_dir="npm/${PKG_SCOPE}"
mkdir -p "$main_dir/bin"
# wrapper 是按主包 package.json 自检测的通用脚本，复制为 <BIN>.js
cp "$WRAPPER_SRC" "$main_dir/bin/${BIN_NAME}.js"

# 两个 aproxy 主包都携带同一份文档。这里有发布凭据，不执行下载来的程序；
# 用相同输入重打总包，与只读发布任务已核验的产物逐字节比较。
if [ "$BIN_NAME" = "aproxy" ]; then
  sed "1s|.*|# ${PKG_SCOPE}|" "npm/aproxy/README.md" >"$main_dir/README.md"
  if [ -n "${RELEASE_TAG:-}" ] && [ ! -f "$ASSET_DIR/aproxy-skills.zip" ]; then
    gh release download "$RELEASE_TAG" -R MoYeRanqianzhi/aProxy -p aproxy-skills.zip -D "$ASSET_DIR"
  fi
  python3 .github/scripts/package-skills.py "$VERSION" "$main_dir/skills" --verified-archive "$ASSET_DIR/aproxy-skills.zip"
elif [ "$GROUP" = "tui" ]; then
  cp aproxy-tui/README.md "$main_dir/README.md"
fi

opt_deps=""
for m in "${MAPPINGS[@]}"; do
  IFS=: read -r suffix _ <<<"$m"
  [ -n "$opt_deps" ] && opt_deps+=","$'\n'
  opt_deps+="    \"${PKG_SCOPE}-${suffix}\": \"${VERSION}\""
done

# format 组主包不带 README/skills（description 已表意；skill 只随两个 aproxy 组）
files_json='"bin/", "README.md", "skills/"'
if [ "$GROUP" = "format" ]; then
  files_json='"bin/"'
elif [ "$GROUP" = "tui" ]; then
  files_json='"bin/aproxy-tui.js", "README.md"'
fi

cat >"$main_dir/package.json" <<EOF
{
  "name": "${PKG_SCOPE}",
  "version": "${VERSION}",
  "description": "${PKG_DESC}",
  "license": "MIT",
  "repository": {
    "type": "git",
    "url": "git+${REPO_URL}.git"
  },
  "keywords": ["proxy", "retry", "api", "agent", "llm", "claude"],
  "bin": {
    "${BIN_NAME}": "bin/${BIN_NAME}.js"
  },
  "files": [${files_json}],
  "engines": {
    "node": ">=18"
  },
  "optionalDependencies": {
${opt_deps}
  }
}
EOF
echo "   组包 ${main_dir}"

# ---- 发布：平台包全部就位后才发主包（optionalDependencies 指向的版本须已存在）----
if [ -n "${NPM_TOKEN:-}" ]; then
  echo "== 使用 NPM_TOKEN 认证（trusted publishing 绑定前的首发路径）"
  # npm 自行从本次进程环境展开占位符；不把令牌写入用户的长期配置或命令行。
  auth_config=$(mktemp)
  trap 'rm -f "$auth_config"' EXIT
  printf '%s\n' '//registry.npmjs.org/:_authToken=${NPM_TOKEN}' >"$auth_config"
  # Windows 上的 npm 由原生 Node 读取配置文件，不能把 MSYS 的 /tmp 路径原样传给它。
  if command -v cygpath >/dev/null; then
    NPM_CONFIG_USERCONFIG=$(cygpath -w "$auth_config")
  else
    NPM_CONFIG_USERCONFIG="$auth_config"
  fi
  export NPM_CONFIG_USERCONFIG
fi

DIST_TAG=$(npm_dist_tag "$VERSION")
echo "== 版本 ${VERSION} → npm dist-tag ${DIST_TAG}"

# $1 = 包目录，$2 = 包名。已存在的版本跳过（re-run 时的预期情况），dry-run 下同样
# 先查询，输出与真实发布时一致的跳过/发布判断。
publish_pkg() {
  if npm_version_exists "$2" "$VERSION"; then
    echo "== 跳过 $2@${VERSION}：registry 上已存在该版本"
    return 0
  fi
  echo "== npm publish $2@${VERSION} --tag ${DIST_TAG} ${DRY_RUN}"
  (cd "$1" && npm publish --access public --tag "$DIST_TAG" $DRY_RUN)
}

for m in "${MAPPINGS[@]}"; do
  IFS=: read -r suffix _ <<<"$m"
  publish_pkg "npm/${PKG_SCOPE}-${suffix}" "${PKG_SCOPE}-${suffix}"
done

publish_pkg "$main_dir" "$PKG_SCOPE"

echo "== npm 渠道发布完成（${PKG_SCOPE} 组）"
