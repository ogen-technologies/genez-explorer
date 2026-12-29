//! Use cases and bounded navigation workers. No GUI or concrete HTTP dependency.
mod browser;
mod cookies;
mod navigation;
mod page;
pub mod ports;
pub mod profiles;
mod runtime;
mod tabs;
mod tiles;
pub use tabs::{
    validate_group_name, SessionGroup, TabDrop, TabGroup, TabGroupId, TabItem,
    TabLayoutPreferences, TabMove, TabPlacement,
};
pub use tiles::TiledFrame;
pub mod site_cookies;

pub use browser::{Browser, Tab, MAX_TABS};
pub use navigation::{normalize_address, NavigationReport};
pub use page::{
    GraphicsBackend, InputModifiers, MouseButton, PageCapabilities, PageCursor, PageDamage,
    PageEvent, PageExternalFrame, PageFailure, PageFrame, PageInput, PageMediaStatus, PageOpen,
    PagePort, PageRect, PageStorageSite, PageSurface, PageSurfaceResource, PointerAction,
    PresentationStage, ResourceUsage, TabLifecycle,
};
pub use ports::SessionKey;
pub use ports::{
    BytesResponse, DocumentResponse, FetchRequest, FetchResponse, HttpReadMethod, NetworkPort,
    ResourceRequestOptions, ScriptPort,
};

/// An embedded, offline document; this is a fixture, never fabricated live traffic.
pub const DEMO_HTML: &str = include_str!("../fixtures/welcome.html");
