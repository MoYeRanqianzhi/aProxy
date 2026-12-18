//! 交互视图只在打开时按秒采样。历史随运行身份走，不把端口当作实例的永久标识。
mod dashboard;

use super::{InstanceStatus, Path, io, sample};
use aproxy_ipc::{i18n, registry::port_of, wire::Activity};
use crossterm::{
    cursor::Show,
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
        MouseButton, MouseEventKind,
    },
    execute,
    style::ResetColor,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{Terminal, backend::CrosstermBackend, layout::Rect};
use std::{
    collections::{HashMap, VecDeque},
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
struct RestoreTerminal;
impl Drop for RestoreTerminal {
    fn drop(&mut self) {
        // Windows 的鼠标捕获保存的是进入原始模式后的控制台状态，须按相反顺序撤销。
        // 单独执行，捕获未成功时也要归还光标和主屏幕。
        let _ = execute!(io::stdout(), DisableMouseCapture);
        let _ = execute!(io::stdout(), ResetColor, Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

/// 只记录当前帧实际画出的操作区域。滚动偏移、双宽字符和缩放都由排版决定，
/// 事件处理不再按行号或文字长度推算坐标。
type HitMap = Vec<(Rect, Action)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Step(isize),
    Select(usize),
    ToggleRange,
    Refresh,
    Resize,
    Quit,
}

fn action(event: Event, hits: &HitMap) -> Option<Action> {
    match event {
        Event::Resize(..) => Some(Action::Resize),
        Event::Key(key) if key.kind != KeyEventKind::Release => match key.code {
            KeyCode::Char('q') | KeyCode::Esc => Some(Action::Quit),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                Some(Action::Quit)
            }
            KeyCode::Down | KeyCode::Char('j') => Some(Action::Step(1)),
            KeyCode::Up | KeyCode::Char('k') => Some(Action::Step(-1)),
            KeyCode::Tab => Some(Action::ToggleRange),
            KeyCode::Char('r') => Some(Action::Refresh),
            _ => None,
        },
        Event::Mouse(mouse) => match mouse.kind {
            MouseEventKind::ScrollUp => Some(Action::Step(-1)),
            MouseEventKind::ScrollDown => Some(Action::Step(1)),
            // 只响应按下，松开不再触发第二次切换，移动也不引起重画。
            MouseEventKind::Down(MouseButton::Left) => hits.iter().find_map(|(rect, action)| {
                rect.contains((mouse.column, mouse.row).into())
                    .then_some(*action)
            }),
            _ => None,
        },
        _ => None,
    }
}

/// 一段相邻快照给出两个累计量的变化率。它们与实例自身的长周期时间桶是两种数据，
/// 不把一个两分钟的总数摊到每一秒，也不把看板打开前的请求画成第一秒的尖峰。
const SAMPLES: usize = 30;
struct Traffic {
    at: Instant,
    totals: [u64; 2],
    rates: VecDeque<[f64; 2]>,
}

impl Traffic {
    fn observe(previous: Option<Self>, activity: &Activity, at: Instant) -> Self {
        let totals = [activity.requests_total, activity.retries_total];
        let Some(mut series) =
            previous.filter(|s| totals[0] >= s.totals[0] && totals[1] >= s.totals[1])
        else {
            return Self {
                at,
                totals,
                rates: VecDeque::new(),
            };
        };
        let elapsed = at.duration_since(series.at);
        // 连按刷新仍更新表格，但不切碎正在采集的区间。慢 IPC 按实际间隔折算速率。
        if elapsed >= Duration::from_millis(750) {
            if series.rates.len() == SAMPLES {
                series.rates.pop_front();
            }
            series.rates.push_back(std::array::from_fn(|i| {
                (totals[i] - series.totals[i]) as f64 / elapsed.as_secs_f64()
            }));
            series.at = at;
            series.totals = totals;
        }
        series
    }
}

struct Run {
    status: InstanceStatus,
    traffic: Traffic,
}

#[derive(Default)]
struct Dashboard {
    runs: Vec<Run>,
    selected: usize,
    loaded: bool,
    history: bool,
}

impl Dashboard {
    fn update(&mut self, items: Vec<InstanceStatus>, at: Instant) {
        // 新端口会插入已排序的列表。按运行 ID 同时迁移选择条和采样窗口，已离开的实例
        // 不留任何缓存；即使下一帧同端口又有应答，也要从新的一次采样开始。
        let selected = self
            .runs
            .get(self.selected)
            .map(|r| &r.status.instance.instance_id);
        self.selected = items
            .iter()
            .position(|s| Some(&s.instance.instance_id) == selected)
            .unwrap_or_else(|| self.selected.min(items.len().saturating_sub(1)));
        let mut old: HashMap<_, _> = self
            .runs
            .drain(..)
            .map(|run| (run.status.instance.instance_id, run.traffic))
            .collect();
        self.runs.extend(items.into_iter().map(|status| {
            let previous = old.remove(&status.instance.instance_id);
            let traffic = Traffic::observe(previous, &status.activity, at);
            Run { status, traffic }
        }));
        self.loaded = true;
    }
}

pub fn watch(root: &Path, runtime: tokio::runtime::Runtime) -> io::Result<()> {
    i18n::init_terminal(|| Some(root.to_path_buf()));
    terminal::enable_raw_mode()?;
    let _guard = RestoreTerminal;
    execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
    // 后端只把前后两帧不同的单元格写到终端。切换选择和采样都不清屏，缩放由终端重新布局。
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let root = root.to_owned();
    let (request, work) = mpsc::sync_channel(1);
    let (done, frames) = mpsc::channel();
    std::thread::spawn(move || {
        while work.recv().is_ok() {
            let frame = runtime.block_on(sample(&root));
            if done.send((frame, Instant::now())).is_err() {
                break;
            }
        }
    });
    let mut view = Dashboard::default();
    let mut hits = HitMap::new();
    let mut refresh = Instant::now();
    let mut pending = false;
    let mut dirty = true;
    loop {
        // 至多一个在途采样，慢端点不会让刷新在后台堆积，也不会阻塞按键。
        if !pending && Instant::now() >= refresh {
            pending = request.try_send(()).is_ok();
            refresh = Instant::now() + Duration::from_secs(1);
        }
        match frames.try_recv() {
            Ok((frame, at)) => {
                view.update(frame?, at);
                pending = false;
                dirty = true;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err(io::Error::other("snapshot worker stopped"));
            }
            Err(mpsc::TryRecvError::Empty) => (),
        }
        if dirty {
            terminal.draw(|frame| dashboard::draw(frame, &view, i18n::current(), &mut hits))?;
            dirty = false;
        }
        if !event::poll(Duration::from_millis(75))? {
            continue;
        }
        match action(event::read()?, &hits) {
            Some(Action::Quit) => break,
            Some(Action::Step(by)) => {
                view.selected = view
                    .selected
                    .saturating_add_signed(by)
                    .min(view.runs.len().saturating_sub(1));
            }
            Some(Action::Select(index)) => view.selected = index,
            Some(Action::ToggleRange) => view.history = !view.history,
            Some(Action::Refresh) => refresh = Instant::now(),
            Some(Action::Resize) => (),
            None => continue,
        }
        dirty = true;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
