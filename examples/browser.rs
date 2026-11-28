//! The viewer in a browser: the bundle a page loads, built for
//! `wasm32-unknown-unknown` with the `browser` feature by `just
//! build-browser`.
//!
//! It exports the functions a page's script drives the viewer by, which
//! `web/EMBEDDING.md` describes as a contract: `contract_version`, `start`,
//! `stop`, `shutdown`, `set_theme`, `set_read_only`, `status` and `facts`.
//! The logic is the library's ([`petritype_bevy::page`]); what is here is
//! what the page's functions must keep between calls, since they have
//! nowhere else to keep it: whether an app runs, the orders waiting for its
//! next frame, its status and facts, and what wakes it.
//!
//! The test page, `web/test-page`, loads it; its tests are in
//! `web/test-page-tests`. Each start is marked `viewer:start`, and the frame in
//! which the first net since a start is drawn `viewer:first-net`, in the
//! page's performance timeline.
//!
//! ```text
//! just build-browser
//! just page-server
//! ```

/// On the desktop there is nothing to run.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!(
        "The browser example is built for wasm32-unknown-unknown with the browser feature: \
         `just build-browser`, then `just page-server`, and open the address it prints."
    );
}

/// The glue's `init()` runs this; nothing starts until the page calls
/// `start`.
#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(target_arch = "wasm32")]
mod page {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use bevy::prelude::*;
    use js_sys::{Function, Promise};
    use petritype_bevy::page::{self, NO_APP, PageFacts, PageOptions};
    use petritype_bevy::{DrawOnChange, Phase, RemoteNet, Theme, ViewIndex, ViewMode, Wake};
    use wasm_bindgen::prelude::*;
    use web_sys::HtmlCanvasElement;

    /// What the page asks of the app, done at its next frame.
    #[derive(Debug)]
    enum Order {
        Watch(PageOptions),
        Stop,
        Theme(Theme),
        ReadOnly(bool),
        Exit,
    }

    /// What the page's functions keep between calls.
    struct Page {
        /// Whether an app runs, from its start until Bevy drops it.
        alive: bool,
        /// Whether the app has been asked to end.
        exiting: bool,
        /// The canvas the app draws on, and its selector.
        canvas: Option<(String, HtmlCanvasElement)>,
        /// What the app is to do at its next frame.
        orders: VecDeque<Order>,
        /// What wakes the app, which draws only on change.
        wake: Option<Wake>,
        status: String,
        facts: PageFacts,
        /// The theme and mode the next start takes unless its options say.
        theme: Theme,
        read_only: bool,
        /// Whether a logger has been set: once per page.
        logged: bool,
        /// Whether the panic hook has been installed: once per page.
        hooked: bool,
        /// Whether the viewer stopped on a panic.
        panicked: bool,
        /// What the promises `shutdown` returned resolve by.
        ended: Vec<Function>,
    }

    impl Page {
        fn new() -> Page {
            Page {
                alive: false,
                exiting: false,
                canvas: None,
                orders: VecDeque::new(),
                wake: None,
                status: NO_APP.to_string(),
                facts: PageFacts::none(NO_APP),
                theme: Theme::default(),
                read_only: false,
                logged: false,
                hooked: false,
                panicked: false,
                ended: Vec::new(),
            }
        }

        /// Sets the status, and dispatches the event when it changed.
        fn say(&mut self, status: String) {
            if self.status != status {
                if let Some((_, canvas)) = &self.canvas {
                    page::announce(canvas, &status);
                }
                self.facts.status.clone_from(&status);
                self.status = status;
            }
        }

        /// Gives the app an order and wakes it for its next frame.
        fn order(&mut self, order: Order) {
            self.orders.push_back(order);
            if let Some(wake) = &self.wake {
                wake.wake();
            }
        }
    }

    thread_local! {
        static PAGE: RefCell<Page> = RefCell::new(Page::new());
    }

    fn with_page<T>(f: impl FnOnce(&mut Page) -> T) -> T {
        PAGE.with_borrow_mut(f)
    }

    // ----- what the page calls ----------------------------------------------------

    /// The version of these functions.
    #[wasm_bindgen]
    pub fn contract_version() -> u32 {
        page::CONTRACT_VERSION
    }

    /// Starts the viewer on the net the options name, or watches it in place
    /// of the net watched, and says the status.
    #[wasm_bindgen]
    pub fn start(options: JsValue) -> Result<String, JsError> {
        hook_panics();
        let refused = |reason: String| JsError::new(&format!("start: {reason}"));
        let options = js_sys::JSON::stringify(&options)
            .ok()
            .and_then(|text| text.as_string())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(serde_json::Value::Null);
        let options = PageOptions::from_json(&options).map_err(refused)?;
        let running = with_page(|page| -> Result<Option<String>, String> {
            if page.panicked {
                return Err(
                    "the viewer stopped on an error; reload the page to start it again".into(),
                );
            }
            if page.exiting {
                return Err(
                    "the viewer is shutting down; wait for the promise shutdown() returned".into(),
                );
            }
            if !page.alive {
                return Ok(None);
            }
            match &page.canvas {
                Some((selector, _)) if *selector != options.canvas => Err(format!(
                    "the viewer draws on {selector:?}; shut it down before starting it on {:?}",
                    options.canvas
                )),
                _ => {
                    take_settings(page, &options);
                    let (theme, read_only) = (page.theme, page.read_only);
                    page.order(Order::Theme(theme));
                    page.order(Order::ReadOnly(read_only));
                    page.order(Order::Watch(options.clone()));
                    mark("viewer:start");
                    // A fresh connection asks for the state first.
                    page.say(Phase::Syncing.label());
                    Ok(Some(page.status.clone()))
                }
            }
        })
        .map_err(refused)?;
        if let Some(status) = running {
            return Ok(status);
        }
        let canvas = page::canvas(&options.canvas).map_err(refused)?;
        with_page(|page| take_settings(page, &options));
        if let Err(reason) = page::webgl2() {
            return Ok(with_page(|page| {
                page.canvas = Some((options.canvas.clone(), canvas));
                page.say(page::failed(&reason));
                // Nothing runs: the canvas is the page's again, and a
                // later start may take another.
                page.canvas = None;
                page.status.clone()
            }));
        }
        launch(options, canvas);
        Ok(with_page(|page| page.status.clone()))
    }

    /// The theme and mode a start's options name, kept for the starts after.
    fn take_settings(page: &mut Page, options: &PageOptions) {
        if let Some(theme) = options.theme {
            page.theme = theme;
        }
        if let Some(read_only) = options.read_only {
            page.read_only = read_only;
        }
    }

    /// Drops the connection, which ends its event stream and its requests at
    /// once, and leaves the canvas empty, keeping the app.
    #[wasm_bindgen]
    pub fn stop() {
        with_page(|page| {
            if page.alive && !page.exiting {
                page.order(Order::Stop);
            }
        });
    }

    /// Ends the app: a promise that resolves once it has ended.
    #[wasm_bindgen]
    pub fn shutdown() -> Promise {
        Promise::new(&mut |resolve, _reject| {
            let now = with_page(|page| {
                if !page.alive {
                    return true;
                }
                page.ended.push(resolve.clone());
                if !page.exiting {
                    page.exiting = true;
                    page.order(Order::Exit);
                }
                false
            });
            if now {
                let _ = resolve.call0(&JsValue::UNDEFINED);
            }
        })
    }

    /// Draws in `"light"` or `"dark"`, from the next frame, and in every
    /// start after unless its options say otherwise.
    #[wasm_bindgen]
    pub fn set_theme(theme: JsValue) -> Result<(), JsError> {
        let name = theme
            .as_string()
            .ok_or_else(|| JsError::new("set_theme: the theme is \"light\" or \"dark\""))?;
        let theme = page::theme_named(&name)
            .map_err(|reason| JsError::new(&format!("set_theme: {reason}")))?;
        with_page(|page| {
            page.theme = theme;
            if page.alive && !page.exiting {
                page.order(Order::Theme(theme));
            }
        });
        Ok(())
    }

    /// Makes the view read-only, or not, from the next frame, and in every
    /// start after unless its options say otherwise.
    #[wasm_bindgen]
    pub fn set_read_only(read_only: JsValue) -> Result<(), JsError> {
        let read_only = read_only
            .as_bool()
            .ok_or_else(|| JsError::new("set_read_only: read-only is true or false"))?;
        with_page(|page| {
            page.read_only = read_only;
            if page.alive && !page.exiting {
                page.order(Order::ReadOnly(read_only));
            }
        });
        Ok(())
    }

    /// The status as text.
    #[wasm_bindgen]
    pub fn status() -> String {
        with_page(|page| page.status.clone())
    }

    /// The status and what the viewer holds, as one line of JSON.
    #[wasm_bindgen]
    pub fn facts() -> String {
        with_page(|page| page.facts.to_json())
    }

    // ----- the app ------------------------------------------------------------------

    /// Builds the app on `canvas` and hands it to the windowing library's
    /// event loop, which on the web returns at once and runs it from the
    /// page's callbacks.
    fn launch(options: PageOptions, canvas: HtmlCanvasElement) {
        let (theme, read_only, log) = with_page(|page| {
            let log = !page.logged;
            page.logged = true;
            (page.theme, page.read_only, log)
        });
        mark("viewer:start");
        let mut app = page::app(&options, theme, read_only, log);
        app.insert_resource(FirstNet { waiting: true })
            .insert_resource(Alive)
            .add_systems(PreUpdate, obey)
            .add_systems(Last, (note_first_net, report));
        let wake = app.world().resource::<DrawOnChange>().wake().cloned();
        let status = app.world().resource::<RemoteNet>().status();
        with_page(|page| {
            page.alive = true;
            page.exiting = false;
            page.wake = wake;
            page.orders.clear();
            page.canvas = Some((options.canvas.clone(), canvas));
            page.facts = PageFacts::none(&page.status);
            page.say(status);
        });
        app.run();
    }

    /// Whether the next net drawn is the first since a start.
    #[derive(Resource)]
    struct FirstNet {
        waiting: bool,
    }

    /// Alive while the app is: Bevy drops it with the app's world.
    #[derive(Resource)]
    struct Alive;

    impl Drop for Alive {
        fn drop(&mut self) {
            let ended = PAGE.with(|page| {
                let Ok(mut page) = page.try_borrow_mut() else {
                    return Vec::new();
                };
                page.alive = false;
                page.exiting = false;
                page.wake = None;
                page.orders.clear();
                page.say(NO_APP.to_string());
                page.facts = PageFacts::none(NO_APP);
                page.canvas = None;
                std::mem::take(&mut page.ended)
            });
            for resolve in ended {
                let _ = resolve.call0(&JsValue::UNDEFINED);
            }
        }
    }

    /// Does what the page asked since the last frame, before the viewer's
    /// systems run. A new connection drops the old one at once, which ends
    /// its event stream.
    fn obey(world: &mut World) {
        let orders: Vec<Order> = with_page(|page| page.orders.drain(..).collect());
        for order in orders {
            match order {
                Order::Watch(options) => {
                    page::watch(world, page::connect(&options));
                    world.resource_mut::<FirstNet>().waiting = true;
                }
                Order::Stop => {
                    page::stop(world);
                    world.resource_mut::<FirstNet>().waiting = false;
                }
                Order::Theme(theme) => page::set_theme(world, theme),
                Order::ReadOnly(read_only) => page::set_read_only(world, read_only),
                Order::Exit => {
                    world.write_message(AppExit::Success);
                }
            }
        }
    }

    /// Marks the frame in which the first net since a start is drawn: the
    /// view is built from a live connection. The frame is drawn when this
    /// schedule ends.
    fn note_first_net(index: Res<ViewIndex>, remote: Res<RemoteNet>, mut first: ResMut<FirstNet>) {
        if first.waiting && remote.is_live() && !index.places.is_empty() {
            first.waiting = false;
            mark("viewer:first-net");
        }
    }

    /// Keeps the status and what the viewer holds where `status` and
    /// `facts` read them, and says a new status on the canvas.
    fn report(
        remote: Res<RemoteNet>,
        index: Res<ViewIndex>,
        theme: Res<Theme>,
        mode: Res<ViewMode>,
    ) {
        with_page(|page| {
            let frames = page.facts.frames + 1;
            let facts = PageFacts::of(&remote, &index, *theme, *mode, frames);
            let status = facts.status.clone();
            page.facts = facts;
            page.say(status);
        });
    }

    // ----- the page -----------------------------------------------------------------

    /// Installs, once for the page, the hook that turns a panic into a
    /// `failed: ` status, on the canvas's event too, and logs it with its
    /// stack to the console.
    fn hook_panics() {
        let hooked = with_page(|page| std::mem::replace(&mut page.hooked, true));
        if hooked {
            return;
        }
        std::panic::set_hook(Box::new(|info| {
            let message = page::panic_message(info);
            let location = info.location().map(ToString::to_string);
            page::console_error(&format!("petritype: the viewer panicked: {info}"));
            let status = page::panic_status(&message, location.as_deref());
            let _ = PAGE.try_with(|page| {
                if let Ok(mut page) = page.try_borrow_mut() {
                    page.panicked = true;
                    page.say(status);
                }
            });
        }));
    }

    /// `performance.mark(name)`.
    fn mark(name: &str) {
        if let Some(performance) = web_sys::window().and_then(|window| window.performance()) {
            let _ = performance.mark(name);
        }
    }
}
