//! Lucide paths used by the desktop reference. See assets/Lucide-LICENSE.txt.
use rune::{Color, El, Icon, icon};

macro_rules! line {
    ($name:ident, $path:literal) => {
        #[cfg_attr(not(unix), allow(dead_code))]
        pub static $name: Icon = Icon {
            name: concat!("retty-", stringify!($name)),
            view: 24.0,
            body: concat!(
                r#"<g fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round">"#,
                $path, "</g>"
            ),
        };
    };
}
line!(
    LAPTOP,
    r#"<rect x="4" y="3" width="16" height="13" rx="2"/><path d="m4 16-2 3a1 1 0 0 0 1 1h18a1 1 0 0 0 1-1l-2-3"/>"#
);
line!(
    KEY,
    r#"<path d="M14 12a6 6 0 1 0-2-2L2 20v2h4v-3h3v-3h2l3-4Z"/><circle cx="17" cy="7" r="1"/>"#
);
line!(
    CHANNELS,
    r#"<circle cx="6" cy="18" r="3"/><circle cx="18" cy="6" r="3"/><path d="M9 18h9a3 3 0 0 0 0-6H6a3 3 0 0 1 0-6h9"/>"#
);
line!(PLUS, r#"<path d="M5 12h14"/><path d="M12 5v14"/>"#);
line!(
    PIN,
    r#"<path d="M12 17v5"/><path d="M9 10.76V5a2 2 0 0 1 2-2h2a2 2 0 0 1 2 2v5.76a2 2 0 0 0 .59 1.42l1.7 1.7a1 1 0 0 1-.71 1.7H7.42a1 1 0 0 1-.71-1.7l1.7-1.7A2 2 0 0 0 9 10.76Z"/>"#
);
line!(CLOSE, r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#);
line!(DOWN, r#"<path d="m6 9 6 6 6-6"/>"#);
line!(LEFT, r#"<path d="m15 18-6-6 6-6"/>"#);
line!(RIGHT, r#"<path d="m9 18 6-6-6-6"/>"#);
line!(UP, r#"<path d="m18 15-6-6-6 6"/>"#);
line!(
    SETTINGS,
    r#"<path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915"/><circle cx="12" cy="12" r="3"/>"#
);
line!(
    SPLIT,
    r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M12 3v18"/>"#
);
line!(
    SPLIT_ROWS,
    r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M3 12h18"/>"#
);
line!(PROMPT, r#"<path d="M12 19h8"/><path d="m4 17 6-6-6-6"/>"#);
line!(
    INBOX,
    r#"<polyline points="22 12 16 12 14 15 10 15 8 12 2 12"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11"/>"#
);
line!(
    DOCUMENT,
    r#"<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z"/><path d="M14 2v5a1 1 0 0 0 1 1h5"/><path d="M10 9H8"/><path d="M16 13H8"/><path d="M16 17H8"/>"#
);
line!(
    IMPORT,
    r#"<path d="M12 15V3"/><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><path d="m7 10 5 5 5-5"/>"#
);
line!(
    UPLOAD,
    r#"<path d="M12 3v12"/><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><path d="m17 8-5-5-5 5"/>"#
);
line!(
    COPY,
    r#"<rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>"#
);
line!(CHECK, r#"<path d="M20 6 9 17l-5-5"/>"#);
line!(
    PAGE,
    r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>"#
);
line!(
    FIND,
    r#"<path d="m21 21-4.34-4.34"/><circle cx="11" cy="11" r="8"/>"#
);
line!(
    SERVER,
    r#"<rect width="20" height="8" x="2" y="2" rx="2" ry="2"/><rect width="20" height="8" x="2" y="14" rx="2" ry="2"/><line x1="6" x2="6.01" y1="6" y2="6"/><line x1="6" x2="6.01" y1="18" y2="18"/>"#
);
line!(
    FOLDER_OPEN,
    r#"<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/>"#
);
line!(
    MORE,
    r#"<circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/><circle cx="5" cy="12" r="1"/>"#
);
line!(
    LINK,
    r#"<rect x="16" y="16" width="6" height="6" rx="1"/><rect x="2" y="16" width="6" height="6" rx="1"/><rect x="9" y="2" width="6" height="6" rx="1"/><path d="M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3"/><path d="M12 12V8"/>"#
);
line!(
    ACTIVITY,
    r#"<path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2"/>"#
);
line!(
    FILE_CODE,
    r#"<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z"/><path d="M14 2v5a1 1 0 0 0 1 1h5"/><path d="M10 12.5 8 15l2 2.5"/><path d="m14 12.5 2 2.5-2 2.5"/>"#
);
line!(
    EXPAND,
    r#"<path d="M15 3h6v6"/><path d="m21 3-7 7"/><path d="m3 21 7-7"/><path d="M9 21H3v-6"/>"#
);
line!(MINUS, r#"<path d="M5 12h14"/>"#);
line!(
    PALETTE,
    r#"<path d="M12 22a1 1 0 0 1 0-20 10 9 0 0 1 10 9 5 5 0 0 1-5 5h-2.25a1.75 1.75 0 0 0-1.4 2.8l.3.4a1.75 1.75 0 0 1-1.4 2.8z"/><circle cx="13.5" cy="6.5" r=".5" fill="currentColor"/><circle cx="17.5" cy="10.5" r=".5" fill="currentColor"/><circle cx="6.5" cy="12.5" r=".5" fill="currentColor"/><circle cx="8.5" cy="7.5" r=".5" fill="currentColor"/>"#
);
line!(
    SLIDERS,
    r#"<path d="M10 5H3"/><path d="M12 19H3"/><path d="M14 3v4"/><path d="M16 17v4"/><path d="M21 12h-9"/><path d="M21 19h-5"/><path d="M21 5h-7"/><path d="M8 10v4"/><path d="M8 12H3"/>"#
);
line!(
    KEYBOARD,
    r#"<path d="M10 8h.01"/><path d="M12 12h.01"/><path d="M14 8h.01"/><path d="M16 12h.01"/><path d="M18 8h.01"/><path d="M6 8h.01"/><path d="M7 16h10"/><path d="M8 12h.01"/><rect width="20" height="16" x="2" y="4" rx="2"/>"#
);
line!(
    ADD_PAGE,
    r#"<path d="M12 10v6"/><path d="M9 13h6"/><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>"#
);
line!(
    INFO,
    r#"<circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/>"#
);
line!(
    CIRCLE_HELP,
    r#"<circle cx="12" cy="12" r="10"/><path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3"/><path d="M12 17h.01"/>"#
);
line!(
    ALERT,
    r#"<path d="m10.3 3.9-8.1 14a2 2 0 0 0 1.7 3h16.2a2 2 0 0 0 1.7-3l-8.1-14a2 2 0 0 0-3.4 0Z"/><path d="M12 9v4"/><path d="M12 17h.01"/>"#
);
line!(
    EDIT,
    r#"<path d="M13 21h8"/><path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/>"#
);
line!(
    RESTORE_TAB,
    r#"<path d="M3 12a9 9 0 1 1 3 6.7M3 4v8h8M12 7v5l3 2"/>"#
);
line!(BACK, r#"<path d="m12 19-7-7 7-7"/><path d="M19 12H5"/>"#);
line!(
    ARCHIVE,
    r#"<path d="M13.659 22H18a2 2 0 0 0 2-2V8a2.4 2.4 0 0 0-.706-1.706l-3.588-3.588A2.4 2.4 0 0 0 14 2H6a2 2 0 0 0-2 2v11.5"/><path d="M14 2v5a1 1 0 0 0 1 1h5"/><path d="M8 12v-1"/><path d="M8 18v-2"/><path d="M8 7V6"/><circle cx="8" cy="20" r="2"/>"#
);
line!(
    SHEET,
    r#"<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z"/><path d="M14 2v5a1 1 0 0 0 1 1h5"/><path d="M8 13h2"/><path d="M14 13h2"/><path d="M8 17h2"/><path d="M14 17h2"/>"#
);
line!(
    PHOTO,
    r#"<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z"/><path d="M14 2v5a1 1 0 0 0 1 1h5"/><circle cx="10" cy="12" r="2"/><path d="m20 17-1.296-1.296a2.41 2.41 0 0 0-3.408 0L9 22"/>"#
);
line!(
    SEND,
    r#"<path d="M10.03 15.76a3 3 0 0 0-1.8-1.8l-5.71-2.08a1 1 0 0 1 .1-1.8l17-7a1 1 0 0 1 1.3 1.3l-7 17a1 1 0 0 1-1.86-.04z"/><path d="M20.7 3.3 9.34 14.66"/>"#
);
line!(
    IMPORT_FOLDER,
    r#"<path d="M2 13h8"/><path d="M2 9V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H20a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-1"/><path d="m7 16 3-3-3-3"/>"#
);
line!(
    REFRESH,
    r#"<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M8 16H3v5"/>"#
);
line!(
    PLUG,
    r#"<path d="M12 22v-5"/><path d="M9 8V2"/><path d="M15 8V2"/><path d="M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8Z"/>"#
);
line!(
    CHECK_CIRCLE,
    r#"<circle cx="12" cy="12" r="10"/><path d="m16 9-5.5 5.5L8 12"/>"#
);
line!(OPEN, r#"<path d="M7 7h10v10"/><path d="M7 17 17 7"/>"#);

pub fn symbol(i: &'static Icon, size: f32, color: Color) -> El {
    icon(i, size).color(color)
}
line!(
    SHRINK,
    r#"<path d="M8 3v5H3m13-5v5h5M3 16h5v5m13-5h-5v5"/>"#
);
line!(
    GRID,
    r#"<rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/>"#
);
line!(
    GLOBE,
    r#"<circle cx="12" cy="12" r="10"/><path d="M2 12h20M12 2c-5.5 5.5-5.5 14.5 0 20 5.5-5.5 5.5-14.5 0-20Z"/>"#
);
line!(PORT_FORWARD, r#"<path d="M3 8h17l-4-4m5 12H4l4 4"/>"#);
line!(
    TRASH,
    r#"<path d="M3 6h18M9 6V3h6v3m-10 0 1 14a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1l1-14M10 10v7m4-7v7"/>"#
);
line!(
    BELL,
    r#"<path d="M10.268 21a2 2 0 0 0 3.464 0"/><path d="M3.262 15.326A1 1 0 0 0 4 17h16a1 1 0 0 0 .74-1.673C19.41 13.956 18 12.499 18 8A6 6 0 0 0 6 8c0 4.499-1.411 5.956-2.738 7.326"/>"#
);
line!(
    VOLUME,
    r#"<path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"/><path d="M16 9a5 5 0 0 1 0 6"/><path d="M19.364 18.364a9 9 0 0 0 0-12.728"/>"#
);
line!(
    VOLUME_X,
    r#"<path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"/><line x1="22" x2="16" y1="9" y2="15"/><line x1="16" x2="22" y1="9" y2="15"/>"#
);
line!(
    CARD_NOTIFY,
    r#"<rect width="20" height="14" x="2" y="5" rx="2.5"/><path d="M6 10h6"/><path d="M6 14h9"/>"#
);
line!(
    PAUSE,
    r#"<rect x="6" y="4" width="4" height="16" rx="1"/><rect x="14" y="4" width="4" height="16" rx="1"/>"#
);
line!(PLAY, r#"<polygon points="6 4 20 12 6 20 6 4"/>"#);
line!(
    ROTATE_CCW,
    r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/>"#
);
line!(
    UNPLUG,
    r#"<path d="m19 5 3-3"/><path d="m2 22 3-3"/><path d="M6.3 20.3a2.4 2.4 0 0 0 3.4 0L12 18l-6-6-2.3 2.3a2.4 2.4 0 0 0 0 3.4Z"/><path d="M7.5 13.5 10 11"/><path d="M10.5 16.5 13 14"/><path d="m12 6 6 6 2.3-2.3a2.4 2.4 0 0 0 0-3.4l-2.6-2.6a2.4 2.4 0 0 0-3.4 0Z"/>"#
);
line!(
    SHIELD_CHECK,
    r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/>"#
);
line!(
    HARD_DRIVE,
    r#"<line x1="22" x2="2" y1="12" y2="12"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/><line x1="6" x2="6.01" y1="16" y2="16"/><line x1="10" x2="10.01" y1="16" y2="16"/>"#
);
// Network traffic-flow icon family (24x24, left-to-right routing physics, zero shields):
// - Direct: straight outbound arrow (`o--->`) — traffic leaves directly, no proxy detour
// - Env proxy: arched hop through a proxy waypoint dot (`o╭o╮↘`) — shell env-var proxy relay
// - Transparent proxy (eBPF): 3D cylinder tunnel with arrow emerging (`⦇===→`) — full-session tunnel
// - Proxy detached: broken line with central `x` gap (`-- x -->`) — proxy pipe dropped
line!(
    NET_DIRECT,
    r#"<circle cx="5" cy="12" r="2"/><path d="M7 12h13"/><path d="m15 7 5 5-5 5"/>"#
);
line!(
    NET_PROXY_ENV,
    r#"<circle cx="4.5" cy="17" r="1.8"/><circle cx="12" cy="6.5" r="2.2"/><path d="M5.3 15.3C6.2 10.5 7.8 7.8 9.9 7"/><path d="M14.1 7C16.2 7.8 17.8 10.5 18.7 15.3"/><path d="M15.8 14.3 19 16.5 21 13.2"/>"#
);
line!(
    NET_PROXY_TRANSPARENT,
    r#"<ellipse cx="6.5" cy="12" rx="2.8" ry="6.2"/><path d="M6.5 5.8h9.2"/><path d="M6.5 18.2h9.2"/><path d="M15.7 5.8c1.1 0 2.1 1.4 2.5 3.3"/><path d="M15.7 18.2c1.1 0 2.1-1.4 2.5-3.3"/><path d="M9.3 12h11.7"/><path d="m17.5 8.5 3.5 3.5-3.5 3.5"/>"#
);
line!(
    NET_PROXY_STALE,
    r#"<path d="M2.5 12h5"/><path d="m9.5 9 5 6"/><path d="m14.5 9-5 6"/><path d="M16.5 12h5"/><path d="m18.5 9 3 3-3 3"/>"#
);
line!(
    BOOK_OPEN,
    r#"<path d="M12 7v14"/><path d="M3 18a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1h5a4 4 0 0 1 4 4 4 4 0 0 1 4-4h5a1 1 0 0 1 1 1v13a1 1 0 0 1-1 1h-6a3 3 0 0 0-3 3 3 3 0 0 0-3-3z"/>"#
);
