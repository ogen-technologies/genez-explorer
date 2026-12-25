use super::{Cell, Duration, Event, Events, InputEvent, Instant, RefCell, WebView, emit};
use genez_domain::interaction::{Action, Composition, Notice, web_link};
use servo::{
    AuthenticationRequest, ClipboardAction, ClipboardDelegate, CompositionEvent, CompositionState,
    EmbedderControl, ImeEvent, SelectElement, SelectElementOptionOrOptgroup as Item,
};

/// The page cannot initiate clipboard access. A user command authorises one write.
pub(super) struct Controls {
    tab: u64,
    events: Events,
    sequence: Cell<u64>,
    copy: Cell<Option<(u64, Instant)>>,
    picker: RefCell<Option<(u64, SelectElement, Vec<usize>)>>,
    authentication: RefCell<Option<(u64, AuthenticationRequest)>>,
}

impl Controls {
    pub fn new(tab: u64, events: Events) -> Self {
        Self {
            tab,
            events,
            sequence: Cell::new(0),
            copy: Cell::new(None),
            picker: RefCell::default(),
            authentication: RefCell::default(),
        }
    }
    fn next(&self) -> u64 {
        let id = self.sequence.get().wrapping_add(1);
        self.sequence.set(id);
        id
    }
    pub fn clear(&self) {
        self.copy.set(None);
        self.picker.borrow_mut().take();
        self.authentication.borrow_mut().take();
    }
    fn send(&self, notice: Notice) {
        if notice.valid() {
            emit(
                &self.events,
                Event::Tool {
                    tab: self.tab,
                    notice,
                },
            )
        }
    }
    pub fn link(&self, status: Option<String>) {
        self.send(Notice::Link {
            url: status.filter(|s| web_link(s)),
        });
    }
    pub fn show(&self, control: EmbedderControl) {
        match control {
            EmbedderControl::ContextMenu(menu) => {
                let info = menu.element_info();
                let link = info
                    .link_url
                    .as_ref()
                    .map(ToString::to_string)
                    .filter(|s| web_link(s));
                let image = info
                    .image_url
                    .as_ref()
                    .map(ToString::to_string)
                    .filter(|s| web_link(s));
                self.send(Notice::Context { link, image });
                menu.dismiss();
            }
            EmbedderControl::SelectElement(picker) if !picker.allow_select_multiple() => {
                let mut options = Vec::new();
                for item in picker.options().iter().take(512) {
                    let entries = match item {
                        Item::Option(o) => std::slice::from_ref(o),
                        Item::Optgroup { options, .. } => options.as_slice(),
                    };
                    for o in entries.iter().take(512) {
                        if !o.is_disabled {
                            options.push((o.id, o.label.chars().take(128).collect()));
                            if options.len() == 512 {
                                break;
                            }
                        }
                    }
                    if options.len() == 512 {
                        break;
                    }
                }
                if options.is_empty() {
                    return;
                }
                let selected = picker.selected_options().first().copied();
                let request = self.next();
                self.picker.replace(Some((
                    request,
                    picker,
                    options.iter().map(|(id, _)| *id).collect(),
                )));
                self.send(Notice::Select {
                    request,
                    options,
                    selected,
                });
            }
            _ => {}
        }
    }
    pub fn auth(&self, view: &WebView, auth: AuthenticationRequest) {
        if auth.for_proxy()
            || auth.url().scheme() != "https"
            || !view
                .url()
                .is_some_and(|url| url.origin() == auth.url().origin())
        {
            return;
        }
        let origin = auth.url().origin().ascii_serialization();
        let request = self.next();
        self.authentication.replace(Some((request, auth)));
        self.send(Notice::Authentication { request, origin });
    }
    pub fn command(&self, view: &WebView, action: Action) -> Result<(), String> {
        if !action.valid() {
            return Err("Invalid native control action".into());
        }
        match action {
            Action::Zoom { percent } => view.set_page_zoom(f32::from(percent) / 100.0),
            Action::Copy { request, cut } => {
                self.copy.set(Some((request, Instant::now())));
                view.notify_input_event(InputEvent::EditingAction(if cut {
                    ClipboardAction::Cut
                } else {
                    ClipboardAction::Copy
                }));
            }
            Action::Ime { phase, text } => {
                let state = match phase {
                    Composition::Start => CompositionState::Start,
                    Composition::Update => CompositionState::Update,
                    Composition::End => CompositionState::End,
                    Composition::Dismiss => {
                        view.notify_input_event(InputEvent::Ime(ImeEvent::Dismissed));
                        return Ok(());
                    }
                };
                view.notify_input_event(InputEvent::Ime(ImeEvent::Composition(CompositionEvent {
                    state,
                    data: text,
                })));
            }
            Action::Find {
                request,
                index,
                query,
            } => {
                let events = self.events.clone();
                let tab = self.tab;
                view.evaluate_javascript(format!("\0genez/find/{index}/{query}"), move |result| {
                    let count = match result {
                        Ok(servo::JSValue::Number(n)) => n as usize,
                        _ => 0,
                    };
                    emit(
                        &events,
                        Event::Tool {
                            tab,
                            notice: Notice::Found { request, count },
                        },
                    );
                });
            }
            Action::Choose { request, selection } => {
                // Release the RefCell borrow before calling back into the view.
                let pending = self
                    .picker
                    .borrow_mut()
                    .take_if(|(id, _, _)| *id == request);
                if let Some((_, mut picker, ids)) = pending
                    && let Some(id) = selection.filter(|id| ids.contains(id))
                {
                    picker.select(vec![id]);
                }
            }
            Action::Authenticate {
                request,
                credentials,
            } => {
                let pending = self
                    .authentication
                    .borrow_mut()
                    .take_if(|(id, _)| *id == request);
                if let (Some((_, auth)), Some((mut user, mut password))) = (pending, credentials)
                    && view
                        .url()
                        .is_some_and(|url| url.origin() == auth.url().origin())
                {
                    auth.authenticate(std::mem::take(&mut user.0), std::mem::take(&mut password.0));
                }
            }
        }
        Ok(())
    }
}

impl ClipboardDelegate for Controls {
    fn set_text(&self, _: WebView, text: String) {
        if let Some((request, when)) = self.copy.take()
            && when.elapsed() < Duration::from_secs(1)
        {
            self.send(Notice::Clipboard { request, text });
        }
    }
}
