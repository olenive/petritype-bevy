//! What the viewer has to tell a person beside what the nets do, kept for
//! the session: what was refused, with every reason it has, how the
//! connection fared, and the viewer's own warnings.
//!
//! [`ViewerLog`] is headless. Whatever meets a refusal or has a warning
//! hands it over here, or, over a connection, [`RemoteNet`] keeps it for the
//! frame, and [`keep_lines`] stamps each and puts it in the log once a
//! frame, as [`LogSettings`] allows: a kind turned off is not kept, and the
//! oldest lines go first past the size set. [`log_window`](crate::log_window)
//! draws the log and the last refusal's own line. What the nets did is left
//! out, since the history records that.
//!
//! What a line of the wire that does not read comes to is warned of deep in
//! its reading, where a deserializer takes nothing beside its input:
//! [`warned!`] logs such a warning to the console as `warn!` does and hands
//! it to the [`Listening`] of its thread, which a connection sets for the
//! time it reads the frame's lines and no longer.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use bevy::prelude::*;

use crate::clock::{LaunchTime, NetClock, written};
use crate::marked::Said;
use crate::mirror::NetRes;
use crate::remote::RemoteNet;
use crate::thumbnail::RecordSettings;

/// The size a log is kept to unless set: 2 MB.
pub const LOG_BYTES: usize = 2_000_000;
/// The largest size a log is ever kept to, whatever is set: 100 MB.
pub const MOST_LOG_BYTES: usize = 100_000_000;
/// The longest text of one line, in bytes, before it is cut: a refusal with
/// hundreds of reasons is held whole.
const LINE_BYTES: usize = 64 * 1024;
/// The same of a warning, which may quote a whole line of the wire.
const WARNING_BYTES: usize = 2 * 1024;

/// How long the note beside *Save log* stays.
const SAVE_NOTE: Duration = Duration::from_secs(4);

/// What a line of the log is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogKind {
    /// A press, a launch, an advance or a request the net refused, with every
    /// reason, or one that failed once what was asked had been done, or may
    /// have been.
    Refusal,
    /// How the connection fared: each of its phases, `closed` with its
    /// reason, a gap in the stream, a busy net.
    Connection,
    /// A warning of the viewer's own: something it could not read, save or
    /// build, and a run it stopped.
    Warning,
}

impl LogKind {
    /// Every kind, as the log window lists them.
    pub const ALL: [LogKind; 3] = [LogKind::Refusal, LogKind::Connection, LogKind::Warning];
}

/// What the log keeps, and how much. The settings window edits it.
#[derive(Resource, Debug, Clone, PartialEq, Eq)]
pub struct LogSettings {
    /// Whether refusals are kept: on by default. The refusal's own line is
    /// shown either way.
    pub refusals: bool,
    /// Whether changes of the connection are kept: on by default.
    pub connection: bool,
    /// Whether the viewer's warnings are kept: on by default.
    pub warnings: bool,
    /// The most memory the lines take, in bytes, their text and what each is
    /// stamped with: [`LOG_BYTES`] by default. Past it the oldest lines are
    /// dropped first. Never more than [`MOST_LOG_BYTES`], whatever is set.
    pub max_bytes: usize,
}

impl Default for LogSettings {
    fn default() -> Self {
        LogSettings {
            refusals: true,
            connection: true,
            warnings: true,
            max_bytes: LOG_BYTES,
        }
    }
}

impl LogSettings {
    /// Whether lines of `kind` are kept.
    pub fn keeps(&self, kind: LogKind) -> bool {
        match kind {
            LogKind::Refusal => self.refusals,
            LogKind::Connection => self.connection,
            LogKind::Warning => self.warnings,
        }
    }

    /// The size the log is kept to: [`max_bytes`](LogSettings::max_bytes),
    /// at most [`MOST_LOG_BYTES`].
    pub fn limit(&self) -> usize {
        self.max_bytes.min(MOST_LOG_BYTES)
    }
}

/// Something heard and not yet stamped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Noted {
    pub(crate) kind: LogKind,
    /// For a refusal, whether it is no refusal but a failure: what was asked
    /// was done, or may have been.
    pub(crate) failed: bool,
    /// The net, where it is one inside the loaded net or the net in
    /// process.
    pub(crate) within: Option<Box<str>>,
    pub(crate) text: Box<str>,
}

impl Noted {
    /// `text`, cut where it is longer than a line of its kind may be.
    pub(crate) fn new(kind: LogKind, text: impl Into<String>) -> Self {
        let most = match kind {
            LogKind::Warning => WARNING_BYTES,
            LogKind::Refusal | LogKind::Connection => LINE_BYTES,
        };
        Noted {
            kind,
            failed: false,
            within: None,
            text: cut(text.into(), most).into_boxed_str(),
        }
    }
}

/// `text`, cut at a character's edge where it is longer than `most` bytes,
/// saying how many are left out.
fn cut(mut text: String, most: usize) -> String {
    if text.len() <= most {
        return text;
    }
    let whole = text.len();
    let mut at = most;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    text.truncate(at);
    text.push_str(&format!("... ({} more bytes)", whole - at));
    text
}

/// A line of the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    heard: Noted,
    /// The viewer's own time.
    at: SystemTime,
    /// The net's clock's reading, for a line about a net.
    clock: Option<LaunchTime>,
}

impl LogLine {
    /// What it is about.
    pub fn kind(&self) -> LogKind {
        self.heard.kind
    }

    /// The word it is told by: `refused`, `failed` for a press or a request
    /// that failed with what was asked done, or perhaps done, `connection`
    /// or `warning`.
    pub fn word(&self) -> &'static str {
        match self.heard.kind {
            LogKind::Refusal if self.heard.failed => "failed",
            LogKind::Refusal => "refused",
            LogKind::Connection => "connection",
            LogKind::Warning => "warning",
        }
    }

    /// The net it is about, or the connection's: a remote net's name, `the
    /// net in process`, or the way to a net inside, `transit >
    /// Depot/#17/cabin`. `None` where none is known, before a state say.
    pub fn net(&self) -> Option<&str> {
        self.heard.within.as_deref()
    }

    /// What it says: a refusal in the library's or runner's own words, with
    /// every reason, a pressed control's label before it.
    pub fn text(&self) -> &str {
        &self.heard.text
    }

    /// When it was, by the viewer's own time.
    pub fn at(&self) -> SystemTime {
        self.at
    }

    /// When it was by the net's clock, for a refusal; `None` for the
    /// connection's lines and the viewer's warnings, which are about no
    /// moment of a net's.
    pub fn net_time(&self) -> Option<petritype::SystemTime> {
        self.clock
    }

    /// When it was, as the window says it: `clock 06:10` by the net's clock,
    /// or `14:03:22` by the viewer's own time, in UTC, to the second, with
    /// the date where that is not today's by the same clock.
    pub(crate) fn time_words(&self, now: SystemTime, reading: Option<LaunchTime>) -> String {
        match self.clock {
            Some(clock) => {
                let words =
                    crate::clock::instant_words(whole_second(clock), reading.unwrap_or(clock));
                format!("clock {words}")
            }
            None => {
                let words = crate::clock::instant_words(
                    whole_second(crate::clock::as_launch(self.at)),
                    crate::clock::as_launch(now),
                );
                // A time on a whole minute with its seconds too, so that the
                // viewer's times are of one form.
                if words.rsplit(' ').next().is_some_and(|time| time.len() == 5) {
                    format!("{words}:00")
                } else {
                    words
                }
            }
        }
    }

    /// The line as a saved log has it: both times whole, then the word, the
    /// net and the text, the text's own line breaks indented.
    fn saved(&self) -> String {
        let mut line = written(crate::clock::as_launch(self.at));
        if let Some(clock) = self.clock {
            line.push_str(&format!("  clock {}", written(clock)));
        }
        line.push_str(&format!("  {}", self.word()));
        if let Some(net) = self.net() {
            line.push_str(&format!("  {net}"));
        }
        line.push_str("  ");
        line.push_str(&self.text().replace('\n', "\n    "));
        line.push('\n');
        line
    }
}

/// `time` without its fraction of a second.
fn whole_second(time: LaunchTime) -> LaunchTime {
    let since = time
        .duration_since(LaunchTime::UNIX_EPOCH)
        .unwrap_or_default();
    LaunchTime::UNIX_EPOCH + Duration::from_secs(since.as_secs())
}

/// How much memory something kept takes.
pub(crate) trait Weighed {
    fn bytes(&self) -> usize;
}

impl Weighed for Noted {
    fn bytes(&self) -> usize {
        size_of::<Self>() + self.text.len() + self.within.as_ref().map_or(0, |net| net.len())
    }
}

impl Weighed for LogLine {
    fn bytes(&self) -> usize {
        size_of::<Self>() - size_of::<Noted>() + self.heard.bytes()
    }
}

/// What is kept, oldest first, within a size: the oldest go first.
#[derive(Debug, Clone)]
pub(crate) struct Within<T> {
    kept: VecDeque<T>,
    bytes: usize,
    dropped: u64,
}

impl<T> Default for Within<T> {
    fn default() -> Self {
        Within {
            kept: VecDeque::new(),
            bytes: 0,
            dropped: 0,
        }
    }
}

impl<T: Weighed> Within<T> {
    /// Keeps `item`, and all of them to `limit` bytes.
    pub(crate) fn push(&mut self, item: T, limit: usize) {
        self.bytes += item.bytes();
        self.kept.push_back(item);
        self.hold_to(limit);
    }

    /// Drops the oldest until what is kept takes `limit` bytes at most.
    fn hold_to(&mut self, limit: usize) {
        while self.bytes > limit {
            let Some(oldest) = self.kept.pop_front() else {
                break;
            };
            self.bytes -= oldest.bytes();
            self.dropped += 1;
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    /// Everything kept, oldest first, leaving nothing.
    pub(crate) fn take(&mut self) -> VecDeque<T> {
        self.bytes = 0;
        std::mem::take(&mut self.kept)
    }
}

/// The session's log ([`LogLine`]), and the last refusal, which has a line
/// of its own under the status line: a press, a launch or an advance the
/// net refused, or a firing a press made that failed, each with every
/// reason it has. That line stands until the next press of a control that
/// drives the net, or a click on it; the log keeps it.
///
/// A refusal of a net in process that says why a transition cannot launch
/// is composed from its fields for the line, with the library's words on
/// the hover and in the log; any other is in the words it came in.
///
/// The log is the session's: it is in memory alone, whatever net is shown,
/// and starts empty.
#[derive(Resource, Debug, Default)]
pub struct ViewerLog {
    lines: Within<LogLine>,
    /// What came since the last frame's lines were stamped.
    heard: Within<Noted>,
    /// The refusal its line says, and that line as text.
    refusal: Option<(Said, String)>,
    /// Moves with every change of the lines.
    revision: u64,
    /// The net's clock's reading when the last lines were stamped.
    reading: Option<LaunchTime>,
    /// What the last [`SaveLog`] did, and when, by the app's clock.
    save: Option<(Result<PathBuf, String>, Duration)>,
}

impl ViewerLog {
    /// What the line under the status line says: the last refusal, `Change:
    /// Change is not enabled: no binding`, a control's label before it where
    /// a press of one met it; `None` once a control was pressed since, or
    /// the line clicked.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_ref().map(|(_, text)| text.as_str())
    }

    /// The same, as the line draws it.
    pub(crate) fn refusal_said(&self) -> Option<&Said> {
        self.refusal.as_ref().map(|(said, _)| said)
    }

    /// The lines kept, oldest first.
    pub fn lines(&self) -> impl DoubleEndedIterator<Item = &LogLine> + ExactSizeIterator {
        self.lines.kept.iter()
    }

    /// How much memory the lines take, in bytes: never more than
    /// [`LogSettings::limit`].
    pub fn bytes(&self) -> usize {
        self.lines.bytes
    }

    /// How many lines were dropped for the size.
    pub fn dropped(&self) -> u64 {
        self.lines.dropped
    }

    /// The number of the oldest line kept: each line has one, from 0 in the
    /// order they came, which it keeps as older ones are dropped.
    pub(crate) fn first(&self) -> u64 {
        self.lines.dropped
    }

    /// The line numbered `number`, while it is kept.
    pub(crate) fn line(&self, number: u64) -> Option<&LogLine> {
        let at = usize::try_from(number.checked_sub(self.first())?).ok()?;
        self.lines.kept.get(at)
    }

    /// The net's clock's reading when the last lines came, which their times
    /// are said against.
    pub(crate) fn reading(&self) -> Option<LaunchTime> {
        self.reading
    }

    /// What the last [`SaveLog`] did: the file it wrote, or why it wrote
    /// none; `None` before the first.
    pub fn last_save(&self) -> Option<&Result<PathBuf, String>> {
        self.save.as_ref().map(|(outcome, _)| outcome)
    }

    /// The same while the note beside the button says it, `now` by the
    /// app's clock.
    pub(crate) fn save_note(&self, now: Duration) -> Option<&Result<PathBuf, String>> {
        self.save
            .as_ref()
            .filter(|(_, at)| now.saturating_sub(*at) < SAVE_NOTE)
            .map(|(outcome, _)| outcome)
    }

    /// A number that moves whenever the lines change.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Tells a refusal of the net's, on its line in place of the last and in
    /// the log.
    pub(crate) fn refuse(&mut self, said: impl Into<Said>) {
        self.tell(said.into(), false, None);
    }

    /// Tells a failure after which what was asked stands, or may, or a
    /// firing a press made that failed, as [`refuse`](ViewerLog::refuse) does
    /// a refusal.
    pub(crate) fn fail(&mut self, said: impl Into<Said>) {
        self.tell(said.into(), true, None);
    }

    /// Tells a refusal, or, `failed`, a failure, of the net at `within`, or
    /// of the loaded net or the net in process.
    pub(crate) fn tell(&mut self, said: Said, failed: bool, within: Option<String>) {
        self.hear(Noted {
            failed,
            within: within.map(String::into_boxed_str),
            ..Noted::new(LogKind::Refusal, said.logged())
        });
        let text = said.line.text();
        self.refusal = Some((said, text));
    }

    /// Keeps a warning of the viewer's own. The console's is the caller's.
    pub(crate) fn warn(&mut self, text: impl Into<String>) {
        self.hear(Noted::new(LogKind::Warning, text));
    }

    fn hear(&mut self, heard: Noted) {
        self.heard.push(heard, LOG_BYTES);
    }

    /// The next press of a control, or a click on the line: the line goes.
    /// The resource counts as changed only where there was one.
    pub(crate) fn clear_refusal(log: &mut ResMut<Self>) {
        if log.refusal.is_some() {
            log.refusal = None;
        }
    }

    /// The whole log as text, a line of it for each: what *Save log* writes.
    pub(crate) fn saved(&self) -> String {
        self.lines().map(LogLine::saved).collect()
    }
}

/// Stamps what was heard since the last frame and puts it in the log, as
/// the settings have it, and holds the log to its size: after everything of
/// the frame that tells something. A refusal takes the reading of the net's
/// clock beside the viewer's own time; the connection's lines and the
/// viewer's warnings take the viewer's own time alone, since a simulated
/// clock standing still says nothing of when they came.
pub(crate) fn keep_lines(
    net: Option<Res<NetRes>>,
    remote: Option<ResMut<RemoteNet>>,
    settings: Res<LogSettings>,
    mut log: ResMut<ViewerLog>,
) {
    let mut remote = remote;
    let over = log.bytes() > settings.limit();
    let noted = remote.as_ref().is_some_and(|remote| remote.has_notices());
    if log.heard.is_empty() && !noted && !over {
        return;
    }
    let at = crate::clock::now();
    let (clock, name) = match (&net, &remote) {
        (_, Some(remote)) => (
            remote.clock().map(|clock| clock.reading(at)),
            remote.outer_net_name().map(str::to_string),
        ),
        (Some(net), None) => (
            Some(NetClock::of_net(&net.0, at).reading(at)),
            Some(IN_PROCESS.to_string()),
        ),
        (None, None) => (None, None),
    };
    let mut heard = match remote.as_mut() {
        Some(remote) if noted => remote.take_notices(),
        _ => VecDeque::new(),
    };
    let log = &mut *log;
    heard.extend(log.heard.take());
    for mut heard in heard {
        if !settings.keeps(heard.kind) {
            continue;
        }
        if heard.within.is_none() {
            heard.within = name.clone().map(String::into_boxed_str);
        }
        let clock = clock.filter(|_| heard.kind == LogKind::Refusal);
        log.lines
            .push(LogLine { heard, at, clock }, settings.limit());
    }
    log.lines.hold_to(settings.limit());
    log.reading = clock;
    log.revision += 1;
}

/// Asks for the log to be saved, as the log window's *Save log* button does:
/// written whole, whatever the window shows of it, as text under
/// [`RecordSettings::directory`], made if need be, a line for each,
/// `viewer-<YYYYMMDD-HHMMSS>.log.txt`. Not in a browser, which has no files
/// to write; [`ViewerLog::last_save`] says what came of it.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct SaveLog;

/// Saves the log when asked, after the frame's lines are in it.
pub(crate) fn save_log(
    mut asked: MessageReader<SaveLog>,
    record: Option<Res<RecordSettings>>,
    time: Res<Time>,
    mut log: ResMut<ViewerLog>,
) {
    if asked.read().count() == 0 {
        return;
    }
    let directory = record.map_or_else(
        || RecordSettings::default().directory,
        |record| record.directory.clone(),
    );
    let outcome = write_log(&log.saved(), &directory);
    match &outcome {
        Ok(path) => info!("saved the viewer's log to {}", path.display()),
        Err(why) => {
            let said = format!("the viewer's log was not saved: {why}");
            warn!("{said}");
            log.warn(said);
        }
    }
    log.save = Some((outcome, time.elapsed()));
}

/// Writes `text` under `directory`, in a file named by the time.
#[cfg(not(target_arch = "wasm32"))]
fn write_log(text: &str, directory: &std::path::Path) -> Result<PathBuf, String> {
    let stamp: String = written(crate::clock::launch_now())
        .chars()
        .take_while(|c| *c != '.')
        .filter(|c| c.is_ascii_digit() || *c == 'T')
        .map(|c| if c == 'T' { '-' } else { c })
        .collect();
    let path = directory.join(format!("viewer-{stamp}.log.txt"));
    std::fs::create_dir_all(directory).map_err(|e| format!("{}: {e}", directory.display()))?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// A browser has no files to write.
#[cfg(target_arch = "wasm32")]
fn write_log(_text: &str, _directory: &std::path::Path) -> Result<PathBuf, String> {
    Err("a browser has no files to write".to_string())
}

/// What a net in process is called, which has no name of its own.
const IN_PROCESS: &str = "the net in process";

thread_local! {
    /// What this thread's warnings go to while something listens.
    static HEARD: RefCell<Option<Within<Noted>>> = const { RefCell::new(None) };
}

/// Hears the [`warned!`] of its thread until it is dropped.
pub(crate) struct Listening(());

impl Listening {
    pub(crate) fn begin() -> Self {
        HEARD.set(Some(Within::default()));
        Listening(())
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        HEARD.set(None);
    }
}

/// The warnings heard on this thread since they were last taken, oldest
/// first; none where nothing listens.
pub(crate) fn heard_so_far() -> VecDeque<Noted> {
    HEARD.with_borrow_mut(|heard| heard.as_mut().map(Within::take).unwrap_or_default())
}

/// Hands `text` to what listens on this thread, if anything does. Called
/// by [`warned!`].
pub(crate) fn hand_over(text: String) {
    HEARD.with_borrow_mut(|heard| {
        if let Some(heard) = heard {
            heard.push(Noted::new(LogKind::Warning, text), LOG_BYTES);
        }
    });
}

/// Logs a warning to the console, as `warn!` does, and hands it to what
/// listens on this thread for the viewer's log ([`Listening`]).
macro_rules! warned {
    ($($said:tt)*) => {{
        let said = format!($($said)*);
        bevy::log::warn!("{said}");
        $crate::viewer_log::hand_over(said);
    }};
}
pub(crate) use warned;

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::remote::testing::{bakery_net, city, live_on, six};

    /// A world with a net in process, on a clock standing at 06:00, and an
    /// empty log.
    fn in_process() -> World {
        let mut world = World::new();
        world.insert_resource(NetRes(bakery_net(0.0)));
        world.init_resource::<LogSettings>();
        world.init_resource::<ViewerLog>();
        world
    }

    fn keep(world: &mut World) {
        world.run_system_once(keep_lines).expect("it runs");
    }

    /// Each line's word, net and text.
    fn told(world: &World) -> Vec<(&'static str, Option<String>, String)> {
        world
            .resource::<ViewerLog>()
            .lines()
            .map(|line| {
                (
                    line.word(),
                    line.net().map(str::to_string),
                    line.text().to_string(),
                )
            })
            .collect()
    }

    /// A refusal is stamped with the net's clock's reading beside the
    /// viewer's own time, and told in the library's words where the line was
    /// composed; a warning has the viewer's time alone. Both name the net.
    #[test]
    fn a_refusal_has_the_nets_time_and_a_warning_the_viewers() {
        let mut world = in_process();
        let mut log = world.resource_mut::<ViewerLog>();
        log.refuse("Change: no".to_string());
        log.fail(Said {
            line: crate::marked::Marked::of_plain("short"),
            sentence: Some("the library's own, and 1 more".to_string()),
            full: Some("the library's own; also, another".to_string()),
        });
        log.warn("not saved");
        keep(&mut world);
        let net = || Some("the net in process".to_string());
        assert_eq!(
            told(&world),
            [
                ("refused", net(), "Change: no".to_string()),
                (
                    "failed",
                    net(),
                    "the library's own; also, another".to_string()
                ),
                ("warning", net(), "not saved".to_string()),
            ]
        );
        let log = world.resource::<ViewerLog>();
        let times: Vec<_> = log.lines().map(LogLine::net_time).collect();
        assert_eq!(times, [Some(six()), Some(six()), None]);
        assert_eq!(log.refusal(), Some("short"), "the line as composed");

        let at = SystemTime::UNIX_EPOCH + Duration::from_millis(1_734_012_202_345);
        let mut lines: Vec<LogLine> = log.lines().cloned().collect();
        for line in &mut lines {
            line.at = at;
        }
        assert_eq!(lines[0].time_words(at, Some(six())), "clock 06:00");
        assert_eq!(lines[2].time_words(at, Some(six())), "14:03:22");
        let next_day = at + Duration::from_secs(86_400);
        assert_eq!(lines[2].time_words(next_day, None), "2024-12-12 14:03:22");
        lines[2].at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_734_012_180);
        assert_eq!(lines[2].time_words(at, None), "14:03:00");
        assert_eq!(
            lines[0].saved(),
            "2024-12-12T14:03:22.345Z  clock 2026-12-12T06:00:00.000Z  refused  \
             the net in process  Change: no\n"
        );
    }

    /// A kind turned off is not kept, and what was kept of it stays; the
    /// refusal's own line is said either way.
    #[test]
    fn a_kind_turned_off_is_not_kept() {
        let mut world = in_process();
        world.resource_mut::<ViewerLog>().refuse("one".to_string());
        keep(&mut world);
        world.resource_mut::<LogSettings>().refusals = false;
        let mut log = world.resource_mut::<ViewerLog>();
        log.refuse("two".to_string());
        log.warn("three");
        keep(&mut world);
        let texts: Vec<String> = told(&world).into_iter().map(|(_, _, text)| text).collect();
        assert_eq!(texts, ["one", "three"]);
        assert_eq!(world.resource::<ViewerLog>().refusal(), Some("two"));
        world.resource_mut::<LogSettings>().warnings = false;
        world.resource_mut::<ViewerLog>().warn("four");
        keep(&mut world);
        assert_eq!(told(&world).len(), 2);
    }

    /// A connection's changes are kept in the order they came among the
    /// warnings met as its lines were read, those of a deserializer deep in
    /// a state's reading too; a request a host sent that was refused is a
    /// refusal, with every reason. A line the viewer reads is no line of it.
    #[test]
    fn a_connection_hands_over_its_changes_its_warnings_and_refused_requests() {
        let mut state = city(2);
        state["topology"]["exposed"] = json!("perhaps");
        let (remote, handle) = live_on(state.clone());
        let mut world = World::new();
        world.insert_resource(remote);
        world.init_resource::<LogSettings>();
        world.init_resource::<ViewerLog>();
        keep(&mut world);
        let words: Vec<String> = told(&world)
            .into_iter()
            .map(|(word, _, text)| format!("{word}: {text}"))
            .collect();
        assert_eq!(
            words,
            [
                "connection: loading",
                "connection: syncing",
                "warning: ignored a topology's `exposed`, which is neither true nor false: \
                 \"perhaps\"",
                "connection: live",
            ]
        );
        handle.take_sent();

        let mut remote = world.resource_mut::<RemoteNet>();
        remote
            .request("inject", json!({"place": "Depot", "token": 1}))
            .expect("sent");
        let (id, _, _) = handle.sent_requests().pop().expect("the inject");
        let also: Vec<_> = ["a", "b", "c", "d"]
            .iter()
            .map(|each| json!({"code": "encapsulated_net", "message": each}))
            .collect();
        handle.push(
            json!({"id": id, "error": {"code": "encapsulated_net",
                                       "message": "no; also, a; also, b; also, c, and 1 more",
                                       "data": {"also": also}}})
            .to_string(),
        );
        handle.push("not JSON".to_string());
        handle.push(json!({"method": "stream_gap", "params": {"reason": "lost"}}).to_string());
        remote.pump();
        keep(&mut world);
        let lines = told(&world);
        assert_eq!(
            lines[4],
            (
                "refused",
                Some("transit".to_string()),
                "`inject`: no; also, a; also, b; also, c; also, d".to_string()
            )
        );
        assert_eq!(lines[5].0, "warning");
        assert!(lines[5].2.contains("not JSON"), "{:?}", lines[5]);
        assert_eq!(lines[6].2, "a gap in the stream: lost");
        assert_eq!(lines[7].2, "syncing");
        assert_eq!(lines.len(), 8);
        assert_eq!(
            world.resource::<ViewerLog>().refusal(),
            None,
            "a host's own request, no press of a person's"
        );
        // Nothing listens once the lines are read.
        warned!("outside");
        assert!(heard_so_far().is_empty());
    }

    /// A run a failure stopped says why; one that stopped with nothing left
    /// to do says nothing, the history having it. A net that begins to be
    /// busy is told once, however many answers say so.
    #[test]
    fn a_run_a_failure_stopped_and_a_busy_net_are_told() {
        use crate::run::RunMode;
        let (remote, handle) = live_on(city(2));
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, crate::mirror::MirrorPlugin))
            .insert_resource(remote);
        app.update();
        let mut seen = app.world().resource::<ViewerLog>().lines().len();
        let mut news = |app: &App| {
            let all = told(app.world());
            let new: Vec<String> = all[seen..]
                .iter()
                .map(|(word, _, text)| format!("{word}: {text}"))
                .collect();
            seen = all.len();
            new
        };
        for (stamp, reason, line) in [
            (2, "no_enabled_transitions", None),
            (
                4,
                "transition_failed",
                Some("warning: Activate stopped: transition_failed: the door jammed"),
            ),
        ] {
            *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
            app.update();
            handle.push(
                json!({"method": "execution_stopped",
                       "params": {"reason": reason, "message": "the door jammed",
                                  "marking_stamp": 2, "running": false, "running_stamp": stamp}})
                .to_string(),
            );
            app.update();
            app.update();
            assert_eq!(
                *app.world().resource::<RunMode>(),
                RunMode::Idle,
                "{reason}"
            );
            assert_eq!(news(&app), Vec::from_iter(line), "{reason}");
        }
        for _ in 0..2 {
            let mut remote = app.world_mut().resource_mut::<RemoteNet>();
            remote.request("inject", json!({})).expect("sent");
            let (id, _, _) = handle.sent_requests().pop().expect("a request");
            handle.push(
                json!({"id": id, "error": {"code": "timeout", "message": "no answer in 60 s"}})
                    .to_string(),
            );
            app.update();
        }
        let news = news(&app);
        assert_eq!(
            news[0],
            "connection: the net is busy: timeout: no answer in 60 s"
        );
        assert_eq!(
            news.iter()
                .filter(|line| line.starts_with("connection"))
                .count(),
            1,
            "{news:?}"
        );
        assert_eq!(
            news[1], "failed: `inject`: no answer in 60 s",
            "it goes on, and is no refusal"
        );
    }

    #[test]
    fn a_line_past_its_length_is_cut_at_a_characters_edge() {
        assert_eq!(cut("abcdef".to_string(), 6), "abcdef");
        assert_eq!(cut("aéb".to_string(), 2), "a... (3 more bytes)");
        let long = Noted::new(LogKind::Warning, "x".repeat(10_000));
        assert!(long.text.len() < WARNING_BYTES + 40, "{}", long.text.len());
        assert_eq!(
            Noted::new(LogKind::Refusal, "x".repeat(10_000)).text.len(),
            10_000,
            "a refusal is held whole"
        );
    }

    /// The size set is held as lines come and as it is lowered, the oldest
    /// lines going first, and no setting makes the log endless. What waits
    /// to be stamped, on the log, on a connection and on a thread that
    /// listens, is held to a size too.
    #[test]
    fn the_log_is_held_to_its_size_in_every_path() {
        assert_eq!(LogSettings::default().limit(), 2_000_000);
        let endless = LogSettings {
            max_bytes: usize::MAX,
            ..default()
        };
        assert_eq!(endless.limit(), MOST_LOG_BYTES);

        let mut world = in_process();
        world.resource_mut::<LogSettings>().max_bytes = 5_000;
        for nth in 0..200 {
            world
                .resource_mut::<ViewerLog>()
                .warn(format!("warning {nth}"));
            keep(&mut world);
            assert!(world.resource::<ViewerLog>().bytes() <= 5_000);
        }
        let log = world.resource::<ViewerLog>();
        let kept = log.lines().len();
        assert_eq!(log.dropped(), 200 - kept as u64);
        assert_eq!(
            log.lines().next().map(LogLine::text),
            Some(format!("warning {}", 200 - kept).as_str()),
            "the oldest went first"
        );
        assert_eq!(log.line(199).map(LogLine::text), Some("warning 199"));
        world.resource_mut::<LogSettings>().max_bytes = 1_000;
        keep(&mut world);
        let log = world.resource::<ViewerLog>();
        assert!(log.bytes() <= 1_000 && log.lines().len() < kept);

        // More than the size in one frame, before anything is stamped.
        let line = "x".repeat(WARNING_BYTES);
        let mut log = ViewerLog::default();
        let (mut remote, handle) = live_on(city(2));
        let listening = Listening::begin();
        for _ in 0..2_000 {
            log.warn(line.clone());
            hand_over(line.clone());
            handle.push(line.clone());
        }
        assert!(log.heard.bytes <= LOG_BYTES);
        HEARD.with_borrow(|heard| {
            assert!(heard.as_ref().expect("listening").bytes <= LOG_BYTES);
        });
        drop(listening);
        remote.pump();
        let noted = remote.take_notices();
        assert!(noted.iter().map(Weighed::bytes).sum::<usize>() <= LOG_BYTES);
        assert!(noted.len() > 100, "{}", noted.len());
    }

    /// A save writes the whole log as text, a line for each, and says where.
    #[test]
    fn the_log_is_saved_as_text_under_the_records_directory() {
        let directory = std::env::temp_dir().join(format!(
            "petritype-bevy-log-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let mut world = in_process();
        world.init_resource::<Time>();
        world.init_resource::<Messages<SaveLog>>();
        world.insert_resource(RecordSettings {
            directory: directory.join("records"),
            ..default()
        });
        world
            .resource_mut::<ViewerLog>()
            .warn("first\nand its second line");
        world.resource_mut::<ViewerLog>().refuse("no".to_string());
        keep(&mut world);
        world.write_message(SaveLog);
        world.run_system_once(save_log).expect("it runs");
        let log = world.resource::<ViewerLog>();
        let path = log.last_save().expect("saved").clone().expect("written");
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("a name");
        assert_eq!(name.len(), "viewer-20261224-140322.log.txt".len(), "{name}");
        let text = std::fs::read_to_string(&path).expect("the file");
        std::fs::remove_dir_all(&directory).expect("cleaned up");
        assert_eq!(text, log.saved());
        assert_eq!(text.lines().count(), 3);
        assert!(text.contains("warning  the net in process  first\n    and its second line\n"));

        // Where nothing can be written, the log says so of itself.
        world.insert_resource(RecordSettings {
            directory: PathBuf::from("Cargo.toml/records"),
            ..default()
        });
        world.write_message(SaveLog);
        world.run_system_once(save_log).expect("it runs");
        assert!(
            world
                .resource::<ViewerLog>()
                .last_save()
                .expect("tried")
                .is_err()
        );
        keep(&mut world);
        let last = told(&world).pop().expect("a line");
        assert_eq!(last.0, "warning");
        assert!(
            last.2.starts_with("the viewer's log was not saved: "),
            "{last:?}"
        );
    }

    proptest! {
        #![proptest_config(crate::prop::config(64))]

        /// Whatever comes, what is kept weighs what it is said to and no
        /// more than the limit, and is the newest.
        #[test]
        fn what_is_kept_is_the_newest_within_the_limit(
            texts in prop::collection::vec("[a-z]{0,400}", 0..60),
            limit in 0usize..8_000,
        ) {
            let mut kept = Within::default();
            for text in &texts {
                kept.push(Noted::new(LogKind::Warning, text.as_str()), limit);
                let weighed: usize = kept.kept.iter().map(Weighed::bytes).sum();
                prop_assert_eq!(kept.bytes, weighed);
                prop_assert!(kept.bytes <= limit);
            }
            let newest = &texts[texts.len() - kept.kept.len()..];
            for (noted, text) in kept.kept.iter().zip(newest) {
                prop_assert_eq!(&*noted.text, text.as_str());
            }
            prop_assert_eq!(kept.dropped as usize + kept.kept.len(), texts.len());
        }
    }
}
