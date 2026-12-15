//! 入站每一行都有限额，超时覆盖写请求与读四行的总时间。交接失败只回收手中的子进程，
//! 不按 pid 或名字查找。已应答的常驻插件由自己的入口管理，实例退出只通知 EOF。
use super::{Failure, Path, PluginEntry, Value, json};
use crate::transform::{Fault, pool};
use aproxy_ipc::redact::Secrets;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

const MAX_LINE: usize = 1024 * 1024;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    v: u8,
    protocol: u8,
    name: String,
    version: String,
    features: Vec<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Rejection {
    code: String,
    reason: String,
}

pub(super) struct Reply {
    pub program: String,
    pub version: String,
    pub layer: Value,
    pub(super) pending: Option<(Pending, ChildStdin)>,
}

fn valid_text(s: &str, limit: usize) -> bool {
    !s.trim().is_empty() && s.len() <= limit && !s.chars().any(char::is_control)
}

fn has_null(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(v) => v.iter().any(has_null),
        Value::Object(m) => m.values().any(has_null),
        _ => false,
    }
}

async fn line(
    reader: &mut BufReader<ChildStdout>,
    name: &str,
    n: usize,
) -> Result<Vec<u8>, Failure> {
    let mut bytes = pool::read_reply(reader, MAX_LINE)
        .await
        .map_err(|f| match f {
            Fault::Died | Fault::Io => {
                let mut e = Failure::new(name, "exited");
                e.details["lines"] = json!(n - 1);
                e
            }
            _ => Failure::invalid(name, n),
        })?;
    bytes.pop();
    if bytes.last() == Some(&b'\r') {
        bytes.pop();
    }
    if n == 1 && bytes.starts_with(b"\xef\xbb\xbf") {
        bytes.drain(..3);
    }
    Ok(bytes)
}

async fn transact(
    name: &str,
    stdin: &mut ChildStdin,
    reader: &mut BufReader<ChildStdout>,
    request: &[u8],
    secrets: &Secrets,
) -> Result<Reply, Failure> {
    stdin
        .write_all(request)
        .await
        .map_err(|_| Failure::new(name, "exited"))?;
    let invalid = |n| Failure::invalid(name, n);
    let id: Identity =
        serde_json::from_slice(&line(reader, name, 1).await?).map_err(|_| invalid(1))?;
    if id.v != 1
        || id.protocol != 1
        || !id.features.is_empty()
        || !valid_text(&id.name, 64)
        || !valid_text(&id.version, 64)
    {
        return Err(invalid(1));
    }
    let layer: Value =
        serde_json::from_slice(&line(reader, name, 2).await?).map_err(|_| invalid(2))?;
    if !layer.is_object() || has_null(&layer) {
        return Err(invalid(2));
    }
    let third = line(reader, name, 3).await?;
    let info: Value = serde_json::from_slice(&third).map_err(|_| invalid(3))?;
    if !info.is_object() {
        return Err(invalid(3));
    }
    match line(reader, name, 4).await?.as_slice() {
        b"success" if info == json!({}) => Ok(Reply {
            program: secrets.replace(&id.name),
            version: secrets.replace(&id.version),
            layer,
            pending: None,
        }),
        b"failure" if layer == json!({}) => {
            let rejection: Rejection = serde_json::from_slice(&third).map_err(|_| invalid(3))?;
            if !valid_text(&rejection.code, 64)
                || !rejection
                    .code
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
                || !valid_text(&rejection.reason, 1024)
            {
                return Err(invalid(3));
            }
            let mut e = Failure::new(name, "failure");
            e.details["code"] = json!(secrets.replace(&rejection.code));
            e.details["reason"] = json!(secrets.replace(&rejection.reason));
            Err(e)
        }
        b"success" => Err(invalid(3)),
        b"failure" => Err(invalid(2)),
        _ => Err(invalid(4)),
    }
}

/// 外层 select 在 stop 时可以取消交接；只有未被接纳的子进程需要随 future 一同终止。
pub(super) struct Pending(Option<Child>);
impl Pending {
    /// 配置层也通过校验之后才交还进程所有权。一次性入口退出即释放管道，
    /// 常驻入口在 session 析构时收到 EOF，不要求它与实例同步退出。
    pub(super) fn accept(mut self, stdin: ChildStdin) -> tokio::sync::oneshot::Sender<()> {
        let mut child = self.0.take().unwrap();
        let (tx, closed) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            tokio::select! {
                _ = child.wait() => (),
                _ = closed => {
                    drop(stdin);
                    let _ = child.wait().await;
                }
            }
        });
        tx
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = child.start_kill();
        }
    }
}

pub(super) async fn exchange(
    entry: &PluginEntry,
    path: &Path,
    home: &Path,
    request: &Value,
    secrets: Secrets,
    dry: bool,
) -> Result<Reply, Failure> {
    let name = &entry.name;
    let mut bytes = serde_json::to_vec(request).expect("plugin request serializes");
    bytes.push(b'\n');
    if bytes.len() > MAX_LINE {
        return Err(Failure::new(name, "request_too_large"));
    }
    let mut command = Command::new(path);
    command
        .current_dir(home)
        .args(&entry.args)
        .envs(&entry.env)
        .env("APROXY_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW；不创建 format worker 的作业对象。
    #[cfg(unix)]
    // SAFETY: setsid 只改当前子进程的会话，不分配内存、不获取用户态锁。
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut pending = Pending(Some(
        command.spawn().map_err(|_| Failure::new(name, "spawn"))?,
    ));
    let child = pending.0.as_mut().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    tokio::spawn(pool::plugin_stderr(
        child.stderr.take().unwrap(),
        secrets.clone(),
        name.clone(),
    ));
    let result = timeout(
        Duration::from_secs(entry.timeout_secs),
        transact(name, &mut stdin, &mut stdout, &bytes, &secrets),
    )
    .await
    .unwrap_or_else(|_| Err(Failure::new(name, "timeout")));
    let mut reply = match result {
        Ok(r) => r,
        Err(mut e) => {
            if let Ok(Some(status)) = child.try_wait() {
                e.details["exit_code"] = json!(status.code());
            } else {
                let _ = child.kill().await;
            }
            return Err(e);
        }
    };
    // 第四行就是交接边界。守护进程可以继续持有 stdout，不能等它关闭才算成功。
    let label = name.clone();
    tokio::spawn(async move {
        if stdout.fill_buf().await.is_ok_and(|buf| !buf.is_empty()) {
            tracing::warn!(plugin=%label, "Unexpected plugin output after line four");
            let _ = tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await;
        }
    });
    if dry {
        drop(stdin);
        if timeout(Duration::from_secs(2), child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
    } else {
        reply.pending = Some((pending, stdin));
    }
    Ok(reply)
}
