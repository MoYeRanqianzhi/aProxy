---
name: windows-dacl-query
description: 改 Windows 上读取、复制或比较文件安全描述符（DACL、属主、标签、资源属性）的代码之前读——Windows Server 2025 上把 DACL 与其他项放进同一次查询会清掉 ACE 的继承标志
metadata:
  type: project
  scope: src/fsx.rs 的 write_atomic_preserving_acl 与 Descriptor 辅助函数；任何读写 Windows 安全描述符的代码与测试
  status: active
  last_verified: 2026-11-30
---

# Windows：DACL 必须单独查询

**事实**：在 GitHub Actions 的 Windows Server 2025（build 26100，镜像 `windows-2025-vs2026`）上，同一个文件句柄用
`GetSecurityInfo` 一次查询属主、主组、DACL、完整性标签、资源属性五项时，返回的 DACL 里每条 ACE 的 `INHERITED_ACE`（SDDL
里的 `ID`）都被清掉，控制字多出 `0x0800`；只查询 DACL 时标志正确。换打开方式（`FILE_FLAG_BACKUP_SEMANTICS`）结果一样。
本机 Windows 11（build 26300，未提权）不出现。

**后果**：外部配置写回（`write_atomic_preserving_acl`）原来用五项查询得到的描述符既做复制又做比较，在 runner 上复制的
输入就是错的，回读对不上而以 1338 拒写，`tests/config_cli.rs` 与 `tests/desktop_ops.rs` 的两个测试失败（t31 合入后）。
旧代码在本机「对上」只是碰巧：父目录有可继承 ACE 时，系统会把写入的显式 ACE 重新标成继承。

**Why:** 继承的 ACE 在父目录变化时会被重算，显式的不会，所以 `ID` 不是可以忽略或归一化的差别。
**How to apply:** DACL 只用 `DACL_SECURITY_INFORMATION` 单独查询；属主、主组、标签、资源属性用另一次不含 DACL 的查询。
复制与回读校验都同口径（同一种掩码）比较，比较 SDDL、ACE 原始字节与 DACL 控制位，不去掉 `ID`。不要为了省一次系统调用把
查询合并回去。本机过了不代表 runner 过，这类改动推送后看 Windows 两个 CI 任务。

**Evidence:** CI run 46279302055 的诊断行（同一源句柄上五项查询 `ace_flags_hex=[00,00,00]`、仅 DACL `[10,10,10]`）；
修复 `2c6612d2` 之后 run 46284765117 全绿。t33 回执 `.agents/codex.local/t33-followups.receipt.md`（本地记录）。
**Recheck when:** runner 镜像或 Windows 版本变化；改动 `src/fsx.rs` 的描述符读取方式。
