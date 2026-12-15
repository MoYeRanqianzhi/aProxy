//! 终端只负责渲染一个快照。每秒至多一次采样，慢 IPC 不阻塞按键或在后台排队。
use super::{InstanceStatus, Path, io, sample};
use aproxy_ipc::registry::port_of;
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute, queue,
    style::{Color, Print, ResetColor, SetBackgroundColor, SetForegroundColor},
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::{
    io::Write,
    sync::mpsc,
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthChar;

/// 配置路径、上游及插件名称可能含任意文本。过滤所有终端控制符，再按显示列截断；
/// 不按 UTF-8 字节切片，也不允许折行覆盖下一行或底部的按键提示。
fn fit(text: &str, columns: usize) -> String {
    let mut left = columns;
    text.chars()
        .filter(|c| !c.is_control())
        .take_while(|c| {
            let width = c.width().unwrap_or(0);
            if width > left {
                return false;
            }
            left -= width;
            true
        })
        .collect()
}

const HEAD: &str = "PORT   STATE          ACTIVE  RETRYING  REQUESTS   RETRIES   RESCUED  UPSTREAM";
fn row(s: &InstanceStatus) -> String {
    let a = &s.activity;
    format!(
        "{:<6} {:<13} {:>7}  {:>8}  {:>8}  {:>8}  {:>8}  {}",
        port_of(&s.instance.listen_addr),
        format!("{:?}", s.state),
        a.in_flight,
        a.retrying,
        a.requests_total,
        a.retries_total,
        a.rescued_total,
        s.instance.base_url
    )
}

pub fn print_once(instances: &[InstanceStatus]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if instances.is_empty() {
        return writeln!(out, "No live instances enrolled in aproxy-tui.");
    }
    writeln!(out, "{HEAD}")?;
    for s in instances {
        writeln!(out, "{}", fit(&row(s), usize::MAX))?;
    }
    Ok(())
}

/// 窗口进入原始模式后，正常退出、读写失败和展开栈都走同一条复原路径。
struct Terminal;
impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), ResetColor, Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

fn trend(buckets: &[u64]) -> String {
    let max = buckets.iter().copied().max().unwrap_or(0).max(1);
    buckets
        .iter()
        .map(|&v| {
            if v == 0 {
                '·'
            } else {
                ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][((v as u128 * 7) / max as u128) as usize]
            }
        })
        .collect()
}

fn draw(items: &[InstanceStatus], selected: usize, loaded: bool) -> io::Result<()> {
    let (w, h) = terminal::size()?;
    let mut out = io::stdout().lock();
    queue!(out, MoveTo(0, 0), Clear(ClearType::All))?;
    let mut line = |y: u16, color: Color, highlight: bool, text: &str| -> io::Result<()> {
        if y >= h {
            return Ok(());
        }
        queue!(out, MoveTo(0, y), SetForegroundColor(color))?;
        if highlight {
            queue!(out, SetBackgroundColor(Color::DarkCyan))?;
        }
        queue!(
            out,
            Print(fit(text, w.saturating_sub(1) as usize)),
            ResetColor
        )
    };
    let active: u64 = items.iter().map(|s| s.activity.in_flight).sum();
    let retrying: u64 = items.iter().map(|s| s.activity.retrying).sum();
    line(
        0,
        Color::Cyan,
        false,
        &format!(
            " aProxy / TUI    {} live    {active} active    {retrying} retrying",
            items.len()
        ),
    )?;
    line(2, Color::DarkGrey, false, &format!("  {HEAD}"))?;
    if items.is_empty() {
        line(
            4,
            Color::White,
            false,
            if loaded {
                "  No live instances enrolled. Start a config with [[plugin]] aproxy-tui."
            } else {
                "  Reading registered instances..."
            },
        )?;
    } else {
        let visible = h.saturating_sub(if h >= 15 { 12 } else { 5 }).max(1) as usize;
        let offset = (selected + 1).saturating_sub(visible);
        for (i, s) in items.iter().enumerate().skip(offset).take(visible) {
            let chosen = i == selected;
            let marker = if chosen { "> " } else { "  " };
            line(
                3 + (i - offset) as u16,
                Color::White,
                chosen,
                &format!("{marker}{}", row(s)),
            )?;
        }
        if h >= 15 {
            let s = &items[selected];
            let a = &s.activity;
            let y = h - 8;
            line(
                y,
                Color::Cyan,
                false,
                &format!(
                    "  {}   {}   {}   PID {}   {} formats / {} plugins",
                    s.instance.listen_addr,
                    s.behavior.delivery,
                    s.instance.launch_reason,
                    s.instance.pid,
                    s.formats.len(),
                    s.plugins.len()
                ),
            )?;
            line(
                y + 1,
                Color::White,
                false,
                &format!(
                    "  Config    {}",
                    s.instance.config_path.as_deref().unwrap_or("(defaults)")
                ),
            )?;
            line(
                y + 2,
                Color::White,
                false,
                &format!("  Upstream  {}", s.instance.base_url),
            )?;
            line(
                y + 3,
                Color::Green,
                false,
                &format!("  Requests  {}", trend(&a.buckets.requests)),
            )?;
            line(
                y + 4,
                Color::Yellow,
                false,
                &format!("  Retries   {}", trend(&a.buckets.retries)),
            )?;
            line(
                y + 5,
                Color::DarkGrey,
                false,
                &format!(
                    "  Last error: {}   |   {} s / bucket",
                    a.last_error.as_ref().map_or("none", |e| e.code.as_str()),
                    a.buckets.width_secs
                ),
            )?;
        }
    }
    line(
        h.saturating_sub(1),
        Color::Cyan,
        false,
        " q quit    ↑/↓ or j/k select    r refresh    •  1 s    •  enrolled instances only",
    )?;
    out.flush()
}

pub fn watch(root: &Path, runtime: tokio::runtime::Runtime) -> io::Result<()> {
    terminal::enable_raw_mode()?;
    let _guard = Terminal;
    execute!(io::stdout(), EnterAlternateScreen, Hide)?;
    let root = root.to_owned();
    let (request, work) = mpsc::sync_channel(1);
    let (done, frames) = mpsc::channel();
    std::thread::spawn(move || {
        while work.recv().is_ok() {
            if done.send(runtime.block_on(sample(&root))).is_err() {
                break;
            }
        }
    });
    let mut items: Vec<InstanceStatus> = Vec::new();
    let mut selected = 0usize;
    let mut loaded = false;
    let mut refresh = Instant::now();
    let mut dirty = true;
    loop {
        if Instant::now() >= refresh {
            let _ = request.try_send(());
            refresh = Instant::now() + Duration::from_secs(1);
        }
        match frames.try_recv() {
            Ok(frame) => {
                let new = frame?;
                // 新实例按端口插入列表时，尽量让选择条跟着同一次运行走。
                selected = items
                    .get(selected)
                    .and_then(|old| {
                        new.iter()
                            .position(|s| s.instance.instance_id == old.instance.instance_id)
                    })
                    .unwrap_or_else(|| selected.min(new.len().saturating_sub(1)));
                items = new;
                loaded = true;
                dirty = true;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err(io::Error::other("snapshot worker stopped"));
            }
            Err(mpsc::TryRecvError::Empty) => (),
        }
        if dirty {
            draw(&items, selected, loaded)?;
            dirty = false;
        }
        if !event::poll(Duration::from_millis(75))? {
            continue;
        }
        match event::read()? {
            Event::Resize(..) => dirty = true,
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                    KeyCode::Down | KeyCode::Char('j') => {
                        selected = (selected + 1).min(items.len().saturating_sub(1))
                    }
                    KeyCode::Up | KeyCode::Char('k') => selected = selected.saturating_sub(1),
                    KeyCode::Char('r') => refresh = Instant::now(),
                    _ => continue,
                }
                dirty = true;
            }
            _ => (),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn control_sequences_cannot_move_the_cursor_or_wrap_wide_text() {
        assert_eq!(fit("\x1b[2J\n中x", 5), "[2J中");
        assert_eq!(fit("abc中", 4), "abc");
        assert_eq!(trend(&[0, 1, u64::MAX]), "·▁█");
    }
}
