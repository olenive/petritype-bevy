//! The page's own interfaces, for a page's program in a browser: the app
//! on a canvas, the check for WebGL2, the canvas by its selector, the
//! status event and the console.

use bevy::app::PanicHandlerPlugin;
use bevy::log::LogPlugin;
use bevy::prelude::*;
use js_sys::{Function, Object, Reflect};
use serde_json::json;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{CustomEvent, CustomEventInit, HtmlCanvasElement};

use super::{PageOptions, STATUS_EVENT};
use crate::PetritypePlugin;
use crate::redraw::DrawOnChangePlugin;
use crate::remote::{BrowserTransport, RemoteNet};
use crate::run::ViewMode;
use crate::theme::Theme;

/// What the viewer says when the browser offers no WebGL2.
const NO_WEBGL2: &str = "this browser offers no WebGL2, which the viewer draws with";

/// The connection the options ask for: the net `netId` at `apiOrigin`,
/// signed in by the page's session cookie, the stream kept open while the
/// page is hidden only under the test option.
pub fn connect(options: &PageOptions) -> RemoteNet {
    if options.test_stream_while_hidden {
        let transport = BrowserTransport::connect(&options.api_origin, &options.net_id)
            .streaming_while_hidden();
        RemoteNet::connect(transport, None, json!({}))
    } else {
        RemoteNet::connect_browser(&options.api_origin, &options.net_id)
    }
}

/// The canvas `selector` names on the page.
///
/// # Errors
///
/// When no element matches, the selector is not one a browser reads, or
/// the element is not a canvas.
pub fn canvas(selector: &str) -> Result<HtmlCanvasElement, String> {
    let document = web_sys::window()
        .and_then(|window| window.document())
        .ok_or("the viewer needs a page with a document")?;
    let found = document
        .query_selector(selector)
        .map_err(|_| format!("`canvas` {selector:?} is not a selector a browser reads"))?;
    let element =
        found.ok_or_else(|| format!("no element on the page matches `canvas` {selector:?}"))?;
    element
        .dyn_into::<HtmlCanvasElement>()
        .map_err(|_| format!("the element `canvas` {selector:?} names is not a canvas"))
}

/// Whether the browser offers WebGL2, asked of a canvas of its own that is
/// never put on the page: a canvas gives one kind of context only, and the
/// page's own must be left for the viewer to take, or for the page's own
/// drawing when there is no WebGL2. The context made is let go at once.
///
/// # Errors
///
/// The sentence a `failed: ` status gives, when there is none.
pub fn webgl2() -> Result<(), String> {
    let scratch = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.create_element("canvas").ok())
        .and_then(|element| element.dyn_into::<HtmlCanvasElement>().ok())
        .ok_or("the viewer needs a page with a document")?;
    match scratch.get_context("webgl2") {
        Ok(Some(context)) => {
            lose(&context);
            Ok(())
        }
        _ => Err(NO_WEBGL2.to_string()),
    }
}

/// Lets a scratch WebGL context go now rather than when it is collected,
/// since a page may hold only so many at once.
fn lose(context: &Object) {
    let method = |target: &JsValue, name: &str| {
        Reflect::get(target, &JsValue::from_str(name))
            .ok()
            .and_then(|method| method.dyn_into::<Function>().ok())
    };
    let extension = method(context, "getExtension")
        .and_then(|get| {
            get.call1(context, &JsValue::from_str("WEBGL_lose_context"))
                .ok()
        })
        .filter(|extension| extension.is_object());
    if let Some(extension) = extension
        && let Some(lose) = method(&extension, "loseContext")
    {
        let _ = lose.call0(&extension);
    }
}

/// The viewer's app on the canvas `options` names, not yet run: Bevy's
/// default plugins with the window on that canvas at its parent's size,
/// the page's own keys left to it and the focus left where it is, the
/// viewer drawing only on change, connected as `options` ask, in `theme`,
/// read-only or not. Bevy's panic handler is left out, since a page's
/// program installs its own, and so is its logger unless `log`, since a
/// page holds one logger for its life and a second app's would fail.
pub fn app(options: &PageOptions, theme: Theme, read_only: bool, log: bool) -> App {
    let window = Window {
        title: "petritype".into(),
        canvas: Some(options.canvas.clone()),
        fit_canvas_to_parent: true,
        // The page's own keys (reload, the developer tools, its own
        // shortcuts) keep working while the canvas has the focus.
        prevent_default_event_handling: false,
        // The page's focus stays where it is until the canvas is clicked.
        focused: false,
        ..default()
    };
    let mut plugins = DefaultPlugins
        .set(WindowPlugin {
            primary_window: Some(window),
            ..default()
        })
        .disable::<PanicHandlerPlugin>();
    if !log {
        plugins = plugins.disable::<LogPlugin>();
    }
    let mode = if read_only {
        ViewMode::ReadOnly
    } else {
        ViewMode::Interactive
    };
    let mut app = App::new();
    app.add_plugins(plugins)
        .add_plugins((PetritypePlugin, DrawOnChangePlugin::default()))
        .insert_resource(connect(options))
        .insert_resource(theme)
        .insert_resource(mode);
    if options.test_panic {
        app.add_systems(Update, panic_for_a_test);
    }
    app
}

/// What the option `testPanic` asks for: a panic in the first frame.
fn panic_for_a_test() {
    panic!("the page asked for a panic with the option testPanic");
}

/// Dispatches the status event on `canvas`, a `CustomEvent` named
/// [`STATUS_EVENT`] whose `detail.status` is `status`, which bubbles. It is
/// dispatched from a microtask, once the call that changed the status or
/// the frame that did has returned to the page, so that a listener may
/// call the page's functions again.
pub fn announce(canvas: &HtmlCanvasElement, status: &str) {
    let detail = Object::new();
    let _ = Reflect::set(
        &detail,
        &JsValue::from_str("status"),
        &JsValue::from_str(status),
    );
    let init = CustomEventInit::new();
    init.set_bubbles(true);
    init.set_detail(&detail);
    let Ok(event) = CustomEvent::new_with_event_init_dict(STATUS_EVENT, &init) else {
        return;
    };
    let dispatch = Reflect::get(canvas, &JsValue::from_str("dispatchEvent"))
        .ok()
        .and_then(|dispatch| dispatch.dyn_into::<Function>().ok());
    if let (Some(window), Some(dispatch)) = (web_sys::window(), dispatch) {
        let bound: Function = JsValue::from(dispatch.bind1(canvas, &event)).unchecked_into();
        window.queue_microtask(&bound);
    }
}

/// `console.error(text)`, with the stack where it was called after it, as
/// a panic's report needs.
pub fn console_error(text: &str) {
    let stack = Reflect::get(&js_sys::Error::new(""), &JsValue::from_str("stack"))
        .ok()
        .and_then(|stack| stack.as_string())
        .unwrap_or_default();
    let console = Reflect::get(&js_sys::global(), &JsValue::from_str("console"));
    let Ok(console) = console else {
        return;
    };
    if let Ok(error) = Reflect::get(&console, &JsValue::from_str("error"))
        .and_then(|error| error.dyn_into::<Function>())
    {
        let _ = error.call1(
            &console,
            &JsValue::from_str(&format!("{text}\n\nStack:\n\n{stack}")),
        );
    }
}
