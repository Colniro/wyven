//! The Tests panel (test explorer): every test of the project, grouped by file, with its last
//! result. `Enter` or a click opens a test, `r` (or a click on its icon) runs it, `a` runs all,
//! `f` the failed ones again. The finding and running is in `testing.rs`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::Instant;

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};
use wyven_render::{Attrs, Buffer, Family, FontSystem, Metrics, Quad, Rgba, Shaping, TextBlock, Wrap};

use crate::editor::{FontMetrics, Rect};
use crate::testing::{self, RunMsg, Status, TestItem};
use crate::theme::Theme;

pub enum TestAction {
    None,
    Open(PathBuf, usize),
    Close,
}

#[derive(Debug, Clone, PartialEq)]
enum Row {
    File(PathBuf),
    Item(usize),
    /// The first line of a failed test's message.
    Message(usize),
}

/// What changed in the background, for the window.
#[derive(Default)]
pub struct Update {
    /// Runner output (for the Output view).
    pub lines: Vec<String>,
    /// A run ended: a summary for the status bar.
    pub finished: Option<String>,
    /// A run started: clear the old output.
    pub started: bool,
}

pub struct TestPanel {
    items: Vec<TestItem>,
    rows: Vec<Row>,
    pub roots: Vec<PathBuf>,
    discovering: Option<Receiver<Vec<TestItem>>>,
    /// Discovered at least once.
    pub loaded: bool,
    run: Option<(testing::Run, Instant)>,
    /// Items that failed in the running run (a later "passed" of another case keeps them failed).
    failed_now: HashSet<usize>,
    /// Files saved during a run, read again when it ends.
    rescan: Vec<(PathBuf, String)>,
    jobs_done: usize,
    selected: usize,
    scroll: usize,
    area: Rect,
    font: FontMetrics,
    family: String,
    top: Buffer,
    list: Buffer,
    list_y: f32,
    keys: [u64; 2],
}

impl TestPanel {
    pub fn new(fs: &mut FontSystem, font: FontMetrics, family: String) -> Self {
        let m = Metrics::new(font.size, font.line_h);
        let mut top = Buffer::new(fs, m);
        let mut list = Buffer::new(fs, m);
        top.set_wrap(Wrap::None);
        list.set_wrap(Wrap::None);
        Self {
            items: Vec::new(),
            rows: Vec::new(),
            roots: Vec::new(),
            discovering: None,
            loaded: false,
            run: None,
            failed_now: HashSet::new(),
            rescan: Vec::new(),
            jobs_done: 0,
            selected: 0,
            scroll: 0,
            area: Rect::default(),
            font,
            family,
            top,
            list,
            list_y: 0.0,
            keys: [0; 2],
        }
    }

    pub fn set_font(&mut self, font: FontMetrics) {
        self.font = font;
        let m = Metrics::new(font.size, font.line_h);
        self.top.set_metrics(m);
        self.list.set_metrics(m);
    }

    pub fn set_area(&mut self, area: Rect) {
        self.area = area;
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        let a = self.area;
        x >= a.x && x < a.x + a.w && y >= a.y && y < a.y + a.h
    }

    /// Looks for tests again under `roots` (in the background).
    pub fn refresh(&mut self, roots: Vec<PathBuf>, wake: Arc<dyn Fn() + Send + Sync>) {
        if self.discovering.is_some() || roots.is_empty() {
            return;
        }
        self.roots = roots.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut all = Vec::new();
            for r in &roots {
                all.extend(testing::discover(r));
            }
            let _ = tx.send(all);
            wake();
        });
        self.discovering = Some(rx);
    }

    /// New items, keeping the last results of tests that are still there.
    fn replace_items(&mut self, mut items: Vec<TestItem>) {
        for it in &mut items {
            if let Some(old) = self.items.iter().find(|o| o.id == it.id && o.file == it.file) {
                it.status = old.status;
                it.message = old.message.clone();
            }
        }
        self.items = items;
        self.rebuild();
    }

    /// A file was saved: read its tests again.
    pub fn file_saved(&mut self, path: &Path, text: &str) {
        if !self.loaded || testing::file_framework_hint(path).is_none() {
            return;
        }
        if self.run.is_some() {
            self.rescan.push((path.to_path_buf(), text.to_string()));
            return;
        }
        let Some(root) = self.roots.iter().find(|r| path.starts_with(r)).cloned() else { return };
        let found = testing::discover_file(path, text, &root);
        let mut items: Vec<TestItem> = self.items.iter().filter(|t| t.file != path).cloned().collect();
        items.extend(found);
        items.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)));
        self.replace_items(items);
    }

    fn rebuild(&mut self) {
        self.rows.clear();
        let mut last: Option<&Path> = None;
        for (i, t) in self.items.iter().enumerate() {
            if last != Some(t.file.as_path()) {
                self.rows.push(Row::File(t.file.clone()));
                last = Some(&t.file);
            }
            self.rows.push(Row::Item(i));
            if t.status == Status::Failed && !t.message.is_empty() {
                self.rows.push(Row::Message(i));
            }
        }
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        self.scroll = self.scroll.min(self.rows.len().saturating_sub(1));
    }

    /// The test around `line` in `path` (the nearest one starting above it).
    pub fn test_at(&self, path: &Path, line: usize) -> Option<usize> {
        self.items.iter().enumerate().filter(|(_, t)| t.file == path && t.line <= line).max_by_key(|(_, t)| t.line).map(|(i, _)| i)
    }

    pub fn tests_in(&self, path: &Path) -> Vec<usize> {
        self.items.iter().enumerate().filter(|(_, t)| t.file == path).map(|(i, _)| i).collect()
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        let n = |s: Status| self.items.iter().filter(|t| t.status == s).count();
        (n(Status::Passed), n(Status::Failed), self.items.len())
    }

    /// Runs the tests `selected` (indexes); `all` runs whole projects. Returns a message.
    pub fn run(&mut self, selected: Vec<usize>, all: bool, wake: Arc<dyn Fn() + Send + Sync>) -> Result<String, String> {
        if self.run.is_some() {
            return Err("Tests are already running (Esc in the Tests panel or Alt → r → x stops them)".into());
        }
        if selected.is_empty() {
            return Err(if self.loaded { "No tests found here".into() } else { "Still looking for tests …".into() });
        }
        let jobs = testing::plan(&self.items, &selected, all)?;
        for &i in &selected {
            self.items[i].status = Status::Running;
            self.items[i].message.clear();
        }
        self.failed_now.clear();
        self.jobs_done = 0;
        let what = if selected.len() == 1 { format!("Running {} …", self.items[selected[0]].label) } else { format!("Running {} tests …", selected.len()) };
        self.run = Some((testing::Run::start(jobs, wake), Instant::now()));
        self.rebuild();
        Ok(what)
    }

    pub fn run_all(&mut self, wake: Arc<dyn Fn() + Send + Sync>) -> Result<String, String> {
        let all: Vec<usize> = (0..self.items.len()).collect();
        self.run(all, true, wake)
    }

    pub fn run_failed(&mut self, wake: Arc<dyn Fn() + Send + Sync>) -> Result<String, String> {
        let failed: Vec<usize> = (0..self.items.len()).filter(|&i| self.items[i].status == Status::Failed).collect();
        if failed.is_empty() {
            return Err("No failed tests".into());
        }
        self.run(failed, false, wake)
    }

    /// The tests of the selected row (a file row: all of its tests).
    pub fn selection_tests(&self) -> Vec<usize> {
        match self.rows.get(self.selected) {
            Some(Row::File(p)) => self.tests_in(p),
            Some(Row::Item(i) | Row::Message(i)) => vec![*i],
            None => Vec::new(),
        }
    }

    pub fn stop(&mut self) -> bool {
        match self.run.take() {
            Some((run, _)) => {
                run.stop();
                for t in &mut self.items {
                    if t.status == Status::Running {
                        t.status = Status::Unknown;
                    }
                }
                self.rebuild();
                true
            }
            None => false,
        }
    }

    pub fn poll(&mut self) -> Update {
        let mut up = Update::default();
        if let Some(rx) = &self.discovering
            && let Ok(items) = rx.try_recv()
        {
            self.discovering = None;
            self.loaded = true;
            self.replace_items(items);
        }
        let Some((run, started)) = &self.run else { return up };
        let started = *started;
        let msgs = run.poll();
        let jobs = run.jobs.clone();
        let mut finished = false;
        for m in msgs {
            match m {
                RunMsg::Line(n, l) => {
                    if self.jobs_done == 0 && n == 0 && up.lines.is_empty() && !up.started {
                        up.started = true;
                    }
                    up.lines.push(l);
                }
                RunMsg::Outcome(n, o) => {
                    for &i in &jobs[n].tests {
                        let t = &mut self.items[i];
                        if !testing::matches(t, &o) {
                            continue;
                        }
                        if o.status == Status::Failed {
                            self.failed_now.insert(i);
                        }
                        if !(self.failed_now.contains(&i) && o.status != Status::Failed) {
                            t.status = o.status;
                        }
                        if !o.message.is_empty() {
                            t.message = o.message.clone();
                        }
                    }
                }
                RunMsg::JobDone(n, r) => {
                    self.jobs_done = n + 1;
                    let why = match &r {
                        Err(e) => {
                            up.lines.push(e.clone());
                            e.clone()
                        }
                        Ok(Some(0)) => "the runner did not report it".to_string(),
                        Ok(_) => "no result: the run failed (Output: Alt → r → o)".to_string(),
                    };
                    for &i in &jobs[n].tests {
                        let t = &mut self.items[i];
                        if t.status == Status::Running {
                            t.status = Status::Unknown;
                            t.message = why.clone();
                        }
                    }
                }
                RunMsg::Finished => finished = true,
            }
        }
        if finished {
            self.run = None;
            let ran: Vec<&TestItem> = jobs.iter().flat_map(|j| j.tests.iter()).map(|&i| &self.items[i]).collect();
            let n = |s: Status| ran.iter().filter(|t| t.status == s).count();
            let (pass, fail, skipped, other) = (n(Status::Passed), n(Status::Failed), n(Status::Skipped), n(Status::Unknown));
            let mut s = format!("Tests: {pass} passed");
            if fail > 0 {
                s.push_str(&format!(", {fail} failed"));
            }
            if skipped > 0 {
                s.push_str(&format!(", {skipped} skipped"));
            }
            if other > 0 {
                s.push_str(&format!(", {other} without result"));
            }
            s.push_str(&format!(" ({:.1} s)", started.elapsed().as_secs_f32()));
            up.finished = Some(s);
            for (path, text) in std::mem::take(&mut self.rescan) {
                self.file_saved(&path, &text);
            }
        }
        self.rebuild();
        up
    }

    fn visible_rows(&self) -> usize {
        let top = self.font.line_h * 1.5;
        (((self.area.h - top) / self.font.line_h).floor() as usize).max(1)
    }

    pub fn scroll_by(&mut self, delta: isize) {
        let max = self.rows.len().saturating_sub(self.visible_rows());
        self.scroll = (self.scroll as isize + delta).clamp(0, max as isize) as usize;
    }

    fn keep_visible(&mut self) {
        let vis = self.visible_rows();
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + vis {
            self.scroll = self.selected + 1 - vis;
        }
    }

    fn open(&self, row: usize) -> TestAction {
        match self.rows.get(row) {
            Some(Row::File(p)) => TestAction::Open(p.clone(), self.items.iter().find(|t| &t.file == p).map_or(0, |t| t.line)),
            Some(Row::Item(i) | Row::Message(i)) => TestAction::Open(self.items[*i].file.clone(), self.items[*i].line),
            None => TestAction::None,
        }
    }

    /// A click: on a test's icon it asks to run it (`Some(true)` in the second value).
    pub fn click(&mut self, x: f32, y: f32) -> (TestAction, bool) {
        if y < self.list_y {
            return (TestAction::None, false);
        }
        let row = self.scroll + ((y - self.list_y) / self.font.line_h) as usize;
        if row >= self.rows.len() {
            return (TestAction::None, false);
        }
        self.selected = row;
        let icon_end = self.area.x + self.font.cell_w * 6.0;
        let on_icon = x < icon_end && matches!(self.rows[row], Row::Item(_) | Row::File(_));
        if on_icon {
            return (TestAction::None, true);
        }
        (self.open(row), false)
    }

    /// Keys; the second value: what to run (`Some(false)` the selection, `Some(true)` all,
    /// and `failed` through `KeyRun::Failed`).
    pub fn key(&mut self, event: &KeyEvent) -> (TestAction, Option<KeyRun>) {
        let n = self.rows.len();
        match &event.logical_key {
            Key::Named(NamedKey::ArrowDown) if n > 0 => {
                self.selected = (self.selected + 1).min(n - 1);
                self.keep_visible();
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.selected = self.selected.saturating_sub(1);
                self.keep_visible();
            }
            Key::Named(NamedKey::PageDown) => {
                self.selected = (self.selected + self.visible_rows()).min(n.saturating_sub(1));
                self.keep_visible();
            }
            Key::Named(NamedKey::PageUp) => {
                self.selected = self.selected.saturating_sub(self.visible_rows());
                self.keep_visible();
            }
            Key::Named(NamedKey::Enter) => return (self.open(self.selected), None),
            Key::Named(NamedKey::Escape) if self.run.is_some() => {
                self.stop();
            }
            Key::Named(NamedKey::Escape) => return (TestAction::Close, None),
            Key::Character(c) => match c.as_str() {
                "r" | " " => return (TestAction::None, Some(KeyRun::Selection)),
                "a" => return (TestAction::None, Some(KeyRun::All)),
                "f" => return (TestAction::None, Some(KeyRun::Failed)),
                _ => {}
            },
            _ => {}
        }
        (TestAction::None, None)
    }

    fn short(&self, path: &Path) -> (String, String) {
        let name = path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
        let dir = path.parent().map_or(String::new(), |d| {
            self.roots
                .iter()
                .find_map(|r| d.strip_prefix(r).ok().map(|rel| rel.to_string_lossy().into_owned()))
                .unwrap_or_else(|| d.to_string_lossy().into_owned())
        });
        (name, dir)
    }

    fn icon(status: Status, theme: &Theme) -> (&'static str, Rgba) {
        match status {
            Status::Unknown => ("○", theme.panel_dim),
            Status::Running => ("◌", theme.accent),
            Status::Passed => ("✓", theme.git_added),
            Status::Failed => ("✗", theme.error),
            Status::Skipped => ("–", theme.panel_dim),
        }
    }

    pub fn prepare(&mut self, fs: &mut FontSystem, theme: &Theme, focused: bool) {
        let attrs = Attrs::new().family(Family::Name(&self.family));
        let (pass, fail, total) = self.counts();
        let mut top: Vec<(String, Rgba)> = vec![("Tests  ".into(), theme.panel_text)];
        top.push((format!("✓ {pass}  "), theme.git_added));
        top.push((format!("✗ {fail}  "), if fail > 0 { theme.error } else { theme.panel_dim }));
        top.push((format!("of {total}"), theme.panel_dim));
        if let Some((_, started)) = &self.run {
            top.push((format!("   ·   running … {:.0} s", started.elapsed().as_secs_f32()), theme.accent));
        } else if self.discovering.is_some() {
            top.push(("   ·   looking for tests …".into(), theme.accent));
        }
        if focused {
            top.push(("   (r runs · a all · f failed · Enter opens)".into(), theme.panel_dim));
        }
        let extra = crate::chrome::size_key(self.area.w, self.font.size);
        let k = crate::chrome::spans_key(top.iter().map(|(t, c)| (t.as_str(), *c)), extra);
        if k != self.keys[0] {
            self.keys[0] = k;
            self.top.set_rich_text(top.iter().map(|(t, c)| (t.as_str(), attrs.clone().color(c.to_glyphon()))), &attrs, Shaping::Advanced, None);
            self.top.shape_until_scroll(fs, false);
        }

        let vis = self.visible_rows();
        let mut spans: Vec<(String, Rgba)> = Vec::new();
        if self.rows.is_empty() {
            let msg = if !self.loaded {
                "Looking for tests …\n"
            } else {
                "No tests found.\nWyven finds Rust #[test], pytest test_*, Jest/Vitest test()/it(),\nGo TestXxx and C# [Fact]/[Test]/[TestMethod].\n"
            };
            spans.push((msg.into(), theme.panel_dim));
        }
        for row in self.rows.iter().skip(self.scroll).take(vis) {
            match row {
                Row::File(path) => {
                    let tests = self.tests_in(path);
                    let worst = if tests.iter().any(|&i| self.items[i].status == Status::Failed) {
                        Status::Failed
                    } else if tests.iter().any(|&i| self.items[i].status == Status::Running) {
                        Status::Running
                    } else if tests.iter().all(|&i| self.items[i].status == Status::Passed) {
                        Status::Passed
                    } else {
                        Status::Unknown
                    };
                    let (icon, color) = Self::icon(worst, theme);
                    let (name, dir) = self.short(path);
                    spans.push((format!("{icon} "), color));
                    spans.push((name, theme.panel_text));
                    spans.push((format!("  {dir}  {}\n", tests.len()), theme.panel_dim));
                }
                Row::Item(i) => {
                    let t = &self.items[*i];
                    let (icon, color) = Self::icon(t.status, theme);
                    spans.push((format!("   {icon} "), color));
                    spans.push((format!("{}\n", t.label), if t.status == Status::Skipped { theme.panel_dim } else { theme.panel_text }));
                }
                Row::Message(i) => {
                    let first = self.items[*i].message.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                    spans.push((format!("       {first}\n"), theme.error));
                }
            }
        }
        let k = crate::chrome::spans_key(spans.iter().map(|(t, c)| (t.as_str(), *c)), extra);
        if k != self.keys[1] {
            self.keys[1] = k;
            self.list.set_rich_text(spans.iter().map(|(t, c)| (t.as_str(), attrs.clone().color(c.to_glyphon()))), &attrs, Shaping::Advanced, None);
            self.list.shape_until_scroll(fs, false);
        }
    }

    pub fn draw<'a>(&'a mut self, theme: &Theme, focused: bool, under: &mut Vec<Quad>, text: &mut Vec<TextBlock<'a>>) {
        let a = self.area;
        let lh = self.font.line_h;
        let pad = self.font.cell_w;
        under.push(Quad { x: a.x, y: a.y, w: a.w, h: a.h, color: theme.panel_bg });
        let top_y = a.y + lh * 0.2;
        self.list_y = top_y + lh * 1.3;
        if !self.rows.is_empty() && self.selected >= self.scroll && self.selected < self.scroll + self.visible_rows() {
            let y = self.list_y + (self.selected - self.scroll) as f32 * lh;
            let color = if focused { theme.row_selected } else { theme.row_selected_unfocused };
            under.push(Quad { x: a.x, y, w: a.w, h: lh, color });
        }
        let clip = Some([a.x as i32, a.y as i32, (a.x + a.w) as i32, (a.y + a.h) as i32]);
        text.push(TextBlock { buffer: &self.top, x: a.x + pad, y: top_y, color: theme.panel_text, clip });
        text.push(TextBlock { buffer: &self.list, x: a.x + pad, y: self.list_y, color: theme.panel_text, clip });
    }

    /// The failed tests' messages in full, for the Output view.
    pub fn failure_report(&self) -> Vec<String> {
        let mut out = Vec::new();
        for t in self.items.iter().filter(|t| t.status == Status::Failed) {
            out.push(format!("✗ {}  ({}:{})", t.id, t.file.display(), t.line + 1));
            out.extend(t.message.lines().map(|l| format!("    {l}")));
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRun {
    Selection,
    All,
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_follow_files_and_failures() {
        let mut fs = FontSystem::new();
        let font = FontMetrics { size: 14.0, line_h: 20.0, cell_w: 8.0 };
        let mut p = TestPanel::new(&mut fs, font, "x".into());
        let item = |file: &str, id: &str, line, status, message: &str| TestItem {
            id: id.into(),
            label: id.into(),
            file: PathBuf::from(file),
            line,
            framework: testing::Framework::Go,
            project: PathBuf::from("."),
            group: "./".into(),
            status,
            message: message.into(),
        };
        p.replace_items(vec![
            item("a_test.go", "TestA", 2, Status::Passed, ""),
            item("a_test.go", "TestB", 9, Status::Failed, "got 1\nwant 2"),
            item("b_test.go", "TestC", 4, Status::Unknown, ""),
        ]);
        assert_eq!(p.rows, [Row::File("a_test.go".into()), Row::Item(0), Row::Item(1), Row::Message(1), Row::File("b_test.go".into()), Row::Item(2)]);
        assert_eq!(p.test_at(Path::new("a_test.go"), 12), Some(1));
        assert_eq!(p.test_at(Path::new("a_test.go"), 1), None);
        assert_eq!(p.counts(), (1, 1, 3));
        // Results survive a new scan when the test is still there.
        p.replace_items(vec![item("a_test.go", "TestB", 10, Status::Unknown, "")]);
        assert_eq!(p.items[0].status, Status::Failed);
        p.selected = 0;
        assert_eq!(p.selection_tests(), [0]);
    }

    /// Finds and runs tests in `dir` until the run ends; returns (id, status, message).
    fn run_dir(dir: &Path, all: bool) -> Vec<(String, Status, String)> {
        let mut fs = FontSystem::new();
        let font = FontMetrics { size: 14.0, line_h: 20.0, cell_w: 8.0 };
        let mut p = TestPanel::new(&mut fs, font, "x".into());
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        p.refresh(vec![dir.to_path_buf()], wake.clone());
        while !p.loaded {
            p.poll();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let started = Instant::now();
        let n = p.items.len();
        let msg = if all { p.run_all(wake) } else { p.run((0..n).collect(), false, wake) };
        println!("{} → {msg:?}", dir.display());
        let mut lines = Vec::new();
        while p.run.is_some() && started.elapsed().as_secs() < 300 {
            let up = p.poll();
            lines.extend(up.lines);
            if let Some(s) = up.finished {
                println!("{s}");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let out: Vec<_> = p.items.iter().map(|t| (t.id.clone(), t.status, t.message.clone())).collect();
        if out.iter().any(|(_, s, _)| *s == Status::Unknown) {
            println!("{}", lines.join("\n"));
        }
        out
    }

    fn status_of(r: &[(String, Status, String)], id: &str) -> Status {
        r.iter().find(|(i, _, _)| i == id).unwrap_or_else(|| panic!("{id} not found in {r:?}")).1
    }

    /// Real runs: `cargo test -p wyven-app -- --ignored real_test_runs --nocapture`. Rust always;
    /// Python with pytest installed; Jest/Vitest in `WYVEN_JS_TEST_PROJECT`; C# in
    /// `WYVEN_CS_TEST_PROJECT` (a folder with a test .csproj).
    #[test]
    #[ignore = "runs cargo and other test runners"]
    fn real_test_runs() {
        let dir = std::env::temp_dir().join(format!("wyven-real-tests-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rust = dir.join("rs");
        std::fs::create_dir_all(rust.join("src")).unwrap();
        std::fs::create_dir_all(rust.join("tests")).unwrap();
        std::fs::write(rust.join("Cargo.toml"), "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n").unwrap();
        std::fs::write(
            rust.join("src").join("lib.rs"),
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn adds() { assert_eq!(add(2, 2), 4); }\n    #[test]\n    fn wrong() { assert_eq!(add(2, 2), 5, \"math\"); }\n    #[test]\n    #[ignore]\n    fn later() {}\n}\n",
        )
        .unwrap();
        std::fs::write(rust.join("tests").join("api.rs"), "#[test]\nfn from_outside() { assert_eq!(demo::add(1, 1), 2); }\n").unwrap();
        for all in [false, true] {
            let r = run_dir(&rust, all);
            assert_eq!(status_of(&r, "tests::adds"), Status::Passed, "{r:?}");
            assert_eq!(status_of(&r, "tests::wrong"), Status::Failed);
            assert!(r.iter().any(|(i, _, m)| i == "tests::wrong" && m.contains("math")), "{r:?}");
            assert_eq!(status_of(&r, "tests::later"), Status::Skipped);
            assert_eq!(status_of(&r, "from_outside"), Status::Passed);
        }

        let has_pytest = std::process::Command::new(crate::tasks::python_exe(&dir)).args(["-m", "pytest", "--version"]).output().is_ok_and(|o| o.status.success());
        if has_pytest {
            let py = dir.join("py");
            std::fs::create_dir_all(py.join("tests")).unwrap();
            std::fs::write(py.join("pyproject.toml"), "[tool.pytest.ini_options]\n").unwrap();
            std::fs::write(
                py.join("tests").join("test_calc.py"),
                "import pytest\n\ndef test_ok():\n    assert 1 + 1 == 2\n\ndef test_bad():\n    assert 1 + 1 == 3\n\nclass TestGroup:\n    @pytest.mark.parametrize('n', [1, 2])\n    def test_param(self, n):\n        assert n == 1\n\n@pytest.mark.skip\ndef test_skip():\n    pass\n",
            )
            .unwrap();
            let r = run_dir(&py, false);
            assert_eq!(status_of(&r, "tests/test_calc.py::test_ok"), Status::Passed, "{r:?}");
            assert_eq!(status_of(&r, "tests/test_calc.py::test_bad"), Status::Failed);
            assert_eq!(status_of(&r, "tests/test_calc.py::TestGroup::test_param"), Status::Failed, "one case fails");
            assert_eq!(status_of(&r, "tests/test_calc.py::test_skip"), Status::Skipped);
        } else {
            println!("pytest not installed: Python skipped");
        }

        for var in ["WYVEN_JS_TEST_PROJECT", "WYVEN_CS_TEST_PROJECT"] {
            for all in [false, true] {
                let Ok(p) = std::env::var(var) else { continue };
                let r = run_dir(Path::new(&p), all);
                for (id, s, m) in &r {
                    println!("{var}: {s:?} {id} {}", m.lines().next().unwrap_or(""));
                }
                assert!(r.iter().any(|(_, s, _)| *s == Status::Passed) && r.iter().all(|(_, s, _)| *s != Status::Unknown && *s != Status::Running), "{r:?}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
