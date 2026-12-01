use std::{
    fmt::{self, Write as _},
    io::{self, Write},
    mem,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};

use tracing::{
    Event, Level, Subscriber,
    field::{Field, Visit},
    level_filters::LevelFilter,
    span,
};
use tracing_subscriber::{
    Layer, Registry,
    layer::{Context, SubscriberExt},
    registry::LookupSpan,
    reload,
    util::SubscriberInitExt,
};

static CONTROLLER: OnceLock<Controller> = OnceLock::new();

struct Controller {
    state: Arc<Mutex<State>>,
    reload: reload::Handle<LevelFilter, Registry>,
}

trait WriteLine: Send + Sync + 'static {
    fn write_line(&self, line: &str);
}

struct Stderr;

impl WriteLine for Stderr {
    fn write_line(&self, line: &str) {
        let _ = io::stderr().lock().write_all(line.as_bytes());
    }
}

struct ReginaldLayer<W> {
    state: Arc<Mutex<State>>,
    writer: W,
}

impl<S, W> Layer<S> for ReginaldLayer<W>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: WriteLine,
{
    fn on_new_span(&self, attrs: &span::Attributes<'_>, id: &span::Id, ctx: Context<'_, S>) {
        let mut fields = SpanFields::default();
        attrs.record(&mut fields);
        if let Some(span) = ctx.span(id) {
            span.extensions_mut().insert(fields);
        }
    }

    fn on_record(&self, id: &span::Id, values: &span::Record<'_>, ctx: Context<'_, S>) {
        if let Some(span) = ctx.span(id) {
            let mut ext = span.extensions_mut();
            if let Some(fields) = ext.get_mut::<SpanFields>() {
                values.record(fields);
            } else {
                let mut fields = SpanFields::default();
                values.record(&mut fields);
                ext.insert(fields);
            }
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let level = *event.metadata().level();
        let line = format_event(event, &ctx);
        if let Some(line) = lock(&self.state).record(level, line) {
            self.writer.write_line(&line);
        }
    }
}

enum State {
    Buffering {
        level: LevelFilter,
        buf: Vec<(Level, String)>,
    },
    Direct(LevelFilter),
}

impl State {
    const fn new() -> Self {
        Self::Buffering {
            level: LevelFilter::WARN,
            buf: Vec::new(),
        }
    }

    fn finish_buffering(&mut self) -> Option<(LevelFilter, Vec<String>)> {
        let Self::Buffering { level, .. } = *self else {
            return None;
        };
        let Self::Buffering { buf, .. } = mem::replace(self, Self::Direct(level)) else {
            return None;
        };
        let lines = buf
            .into_iter()
            .filter(|(l, _)| *l <= level)
            .map(|(_, line)| line)
            .collect();
        Some((level, lines))
    }

    fn record(&mut self, level: Level, line: String) -> Option<String> {
        match *self {
            Self::Buffering { ref mut buf, .. } => {
                buf.push((level, line));
                None
            }
            Self::Direct(max) if level <= max => Some(line),
            Self::Direct(_) => None,
        }
    }

    fn set_level(&mut self, new: LevelFilter) {
        if let Self::Buffering { level, .. } = self {
            *level = new;
        }
    }
}

/// Initializes the logger. Every message is buffered until calling
/// [`finish_buffering`].
pub fn init() {
    let state = Arc::new(Mutex::new(State::new()));
    let (filter, reload) = reload::Layer::new(LevelFilter::TRACE);
    let layer = ReginaldLayer {
        state: Arc::clone(&state),
        writer: Stderr,
    };

    #[expect(
        clippy::expect_used,
        reason = "`try_init` fails only if called twice, and `init` is called once at startup"
    )]
    Registry::default()
        .with(filter)
        .with(layer)
        .try_init()
        .expect("logger is initialized once");

    let _ = CONTROLLER.set(Controller { state, reload });
}

/// Sets the level the buffered records are filtered with. It has no effect
/// after [`finish_buffering`].
pub fn set_level(level: LevelFilter) {
    if let Some(controller) = CONTROLLER.get() {
        lock(&controller.state).set_level(level);
    }
}

/// Writes the buffered logger records that pass the level and switches to
/// direct log output.
pub fn finish_buffering() {
    let Some(controller) = CONTROLLER.get() else {
        return;
    };

    let reloaded = {
        let mut state = lock(&controller.state);
        if let Some((level, buf)) = state.finish_buffering() {
            let mut stderr = io::stderr().lock();
            for line in buf {
                let _ = stderr.write_all(line.as_bytes());
            }
            Some(level)
        } else {
            None
        }
    };

    if let Some(level) = reloaded {
        let _ = controller.reload.reload(level);
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct SpanFields {
    entries: Vec<(&'static str, String)>,
}

impl SpanFields {
    fn set(&mut self, name: &'static str, value: String) {
        if let Some((_, existing)) = self.entries.iter_mut().find(|(k, _)| *k == name) {
            *existing = value;
        } else {
            self.entries.push((name, value));
        }
    }

    fn write_to(&self, out: &mut String) {
        if self.entries.is_empty() {
            return;
        }
        out.push('{');
        for (i, (k, v)) in self.entries.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let _ = write!(out, "{k}={v}");
        }
        out.push('}');
    }
}

impl Visit for SpanFields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.set(field.name(), format_str_value(value));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.set(field.name(), format!("{value:?}"));
    }
}

#[derive(Default)]
struct EventFields {
    message: Option<String>,
    entries: Vec<(&'static str, String)>,
}

impl EventFields {
    fn set(&mut self, name: &'static str, value: String) {
        if name == "message" {
            self.message = Some(value);
        } else if let Some((_, existing)) = self.entries.iter_mut().find(|(k, _)| *k == name) {
            *existing = value;
        } else {
            self.entries.push((name, value));
        }
    }
}

impl Visit for EventFields {
    fn record_str(&mut self, field: &Field, value: &str) {
        let formatted = if field.name() == "message" {
            value.to_owned()
        } else {
            format_str_value(value)
        };
        self.set(field.name(), formatted);
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.set(field.name(), format!("{value:?}"));
    }
}

fn format_str_value(value: &str) -> String {
    if !value.is_empty()
        && !value
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '=')
    {
        value.to_owned()
    } else {
        format!("{value:?}")
    }
}

fn format_event<S>(event: &Event<'_>, ctx: &Context<'_, S>) -> String
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    let meta = event.metadata();
    let origin = match meta.target() {
        t if t == "reginald" || t.starts_with("reginald::") => "reginald",
        t => t,
    };

    let level = format_level(*meta.level());

    let mut line = String::new();
    if origin == "reginald" {
        let _ = write!(line, "[{level}]");
    } else {
        let _ = write!(line, "[{level}] [{origin}]");
    }

    if let Some(scope) = ctx.event_scope(event) {
        let mut first = true;
        for span in scope.from_root() {
            line.push(if first { ' ' } else { ':' });
            first = false;
            line.push_str(span.name());
            if let Some(fields) = span.extensions().get::<SpanFields>() {
                fields.write_to(&mut line);
            }
        }
        if !first {
            line.push(':');
        }
    }

    let mut fields = EventFields::default();
    event.record(&mut fields);

    if let Some(message) = fields.message {
        line.push(' ');
        line.push_str(&message);
    }

    for (k, v) in fields.entries {
        let _ = write!(line, " {k}={v}");
    }

    line.push('\n');
    line
}

fn format_level(level: Level) -> &'static str {
    match level {
        Level::ERROR => "error",
        Level::WARN => "warn",
        Level::INFO => "info",
        Level::DEBUG => "debug",
        Level::TRACE => "trace",
    }
}

#[cfg(test)]
mod tests {
    use tracing::{field, info, info_span};

    use super::*;

    #[derive(Clone, Default)]
    struct BufferWriter {
        lines: Arc<Mutex<Vec<String>>>,
    }

    impl BufferWriter {
        fn take(&self) -> Vec<String> {
            mem::take(&mut *self.lines.lock().unwrap())
        }
    }

    impl WriteLine for BufferWriter {
        fn write_line(&self, line: &str) {
            self.lines.lock().unwrap().push(line.to_owned());
        }
    }

    fn test_subscriber(
        level: LevelFilter,
    ) -> (
        impl Subscriber + Send + Sync,
        Arc<Mutex<State>>,
        BufferWriter,
    ) {
        let state = Arc::new(Mutex::new(State::Direct(level)));
        let writer = BufferWriter::default();
        let subscriber = Registry::default().with(ReginaldLayer {
            state: Arc::clone(&state),
            writer: writer.clone(),
        });
        (subscriber, state, writer)
    }

    fn lines(state: &mut State) -> Vec<String> {
        state.finish_buffering().unwrap().1
    }

    #[test]
    fn default_level_is_warn() {
        let mut state = State::new();
        state.record(Level::WARN, "w".into());
        state.record(Level::INFO, "i".into());
        assert_eq!(lines(&mut state), ["w"]);
    }

    #[test]
    fn buffered_records_use_the_last_set_level() {
        let mut state = State::new();
        state.record(Level::DEBUG, "d".into());
        state.record(Level::TRACE, "t".into());
        state.set_level(LevelFilter::ERROR);
        state.set_level(LevelFilter::DEBUG);
        assert_eq!(lines(&mut state), ["d"]);
    }

    #[test]
    fn records_are_written_directly_after_finish_buffering() {
        let mut state = State::new();
        state.set_level(LevelFilter::INFO);
        assert_eq!(state.finish_buffering(), Some((LevelFilter::INFO, vec![])));
        assert_eq!(state.record(Level::INFO, "i".into()), Some("i".into()));
        assert_eq!(state.record(Level::DEBUG, "d".into()), None);
    }

    #[test]
    fn finishing_twice_does_nothing() {
        let mut state = State::new();
        state.finish_buffering();
        assert_eq!(state.finish_buffering(), None);
    }

    #[test]
    fn formats_plain_and_external_target_events() {
        let (subscriber, _, writer) = test_subscriber(LevelFilter::TRACE);
        tracing::subscriber::with_default(subscriber, || {
            info!("hello");
            info!(target: "other::mod", "from outside");
        });
        assert_eq!(
            writer.take(),
            ["[info] hello\n", "[info] [other::mod] from outside\n"]
        );
    }

    #[test]
    fn formats_structured_event_fields() {
        let (subscriber, _, writer) = test_subscriber(LevelFilter::TRACE);
        tracing::subscriber::with_default(subscriber, || {
            info!(plugin = "file", reason = "has space", count = 2, "loaded");
        });
        assert_eq!(
            writer.take(),
            ["[info] loaded plugin=file reason=\"has space\" count=2\n"]
        );
    }

    #[test]
    fn formats_nested_spans_and_recorded_fields() {
        let (subscriber, _, writer) = test_subscriber(LevelFilter::TRACE);
        tracing::subscriber::with_default(subscriber, || {
            let outer = info_span!("plugin", name = "file").entered();
            let inner = info_span!("resource", id = "nvim", changed = field::Empty);
            let guard = inner.enter();
            inner.record("changed", true);
            info!(target = "/tmp/a", "applied");
            drop(guard);
            drop(outer);
        });
        assert_eq!(
            writer.take(),
            ["[info] plugin{name=file}:resource{id=nvim changed=true}: applied target=/tmp/a\n"]
        );
    }

    #[test]
    fn set_level_has_no_effect_after_finish_buffering() {
        let mut state = State::new();
        state.set_level(LevelFilter::WARN);
        state.finish_buffering();
        state.set_level(LevelFilter::TRACE);
        assert_eq!(state.record(Level::INFO, "i".into()), None);
        assert_eq!(state.record(Level::WARN, "w".into()), Some("w".into()));
    }

    #[test]
    fn off_level_suppresses_all_records() {
        let mut state = State::new();
        state.record(Level::ERROR, "e".into());
        state.set_level(LevelFilter::OFF);
        assert_eq!(lines(&mut state), Vec::<String>::new());
        assert_eq!(state.record(Level::ERROR, "e2".into()), None);
    }

    #[test]
    fn formats_special_string_values_and_span_updates() {
        let (subscriber, _, writer) = test_subscriber(LevelFilter::TRACE);
        tracing::subscriber::with_default(subscriber, || {
            let outer = info_span!("work").entered();
            let inner = info_span!("item", state = "init");
            let guard = inner.enter();
            inner.record("state", "done");
            info!(target: "reginald::config", empty = "", eq = "a=b", quote = "a\"b");
            drop(guard);
            drop(outer);
        });
        assert_eq!(
            writer.take(),
            ["[info] work:item{state=done}: empty=\"\" eq=\"a=b\" quote=\"a\\\"b\"\n"]
        );
    }
}
