//! Turning, moving and zooming a 3D view with the mouse the way the user's CAD program does it.
//! Shared by Ferret Studio and dm3DView, so that the hand finds the same in both. Only the
//! middle and the right button are decided here: the left one selects (or turns, where there
//! is nothing to select), and the wheel always zooms.
//!
//! Taken from the programs' own help pages (2026-12): Onshape "View navigation and the view
//! cube", Fusion "Preferences reference", SOLIDWORKS "Middle Mouse Button Functions", Blender
//! "3D Viewport, Navigation".

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Style {
    #[default]
    Standard,
    Onshape,
    Fusion,
    SolidWorks,
    Blender,
}

/// What a drag does to the view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Turn,
    Pan,
    /// Up is nearer.
    Zoom,
}

/// What is held down during a drag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub middle: bool,
    pub right: bool,
    pub shift: bool,
    pub ctrl: bool,
}

impl Style {
    pub const ALL: [Style; 5] = [
        Style::Standard,
        Style::Onshape,
        Style::Fusion,
        Style::SolidWorks,
        Style::Blender,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Style::Standard => "Standard",
            Style::Onshape => "Onshape",
            Style::Fusion => "Fusion",
            Style::SolidWorks => "SolidWorks",
            Style::Blender => "Blender",
        }
    }

    /// By name, however it is written.
    pub fn named(name: &str) -> Option<Style> {
        Style::ALL
            .into_iter()
            .find(|s| s.name().eq_ignore_ascii_case(name.trim()))
    }

    pub fn by(self, h: Held) -> Option<Move> {
        use Move::*;
        Some(match (self, h.middle, h.right) {
            (_, false, false) => return None,
            (Style::Onshape, _, true) if !h.ctrl => Turn,
            (Style::Onshape, ..) => Pan,
            (Style::Standard, _, true) => Pan,
            (Style::Standard, ..) if h.shift => Pan,
            (Style::Standard, ..) => Turn,
            // The right button only opens menus in the others.
            (_, false, true) => return None,
            (Style::Fusion, ..) if h.shift => Turn,
            (Style::Fusion, ..) => Pan,
            (Style::SolidWorks, ..) if h.ctrl => Pan,
            (Style::SolidWorks, ..) if h.shift => Zoom,
            (Style::Blender, ..) if h.shift => Pan,
            (Style::Blender, ..) if h.ctrl => Zoom,
            (Style::SolidWorks | Style::Blender, ..) => Turn,
        })
    }

    /// What to hold for each move, for help texts.
    pub fn keys(self) -> &'static [(&'static str, Move)] {
        use Move::*;
        match self {
            Style::Standard => &[("Middle", Turn), ("Right", Pan)],
            Style::Onshape => &[("Right", Turn), ("Middle", Pan)],
            Style::Fusion => &[("Shift + middle", Turn), ("Middle", Pan)],
            Style::SolidWorks => &[
                ("Middle", Turn),
                ("Ctrl + middle", Pan),
                ("Shift + middle", Zoom),
            ],
            Style::Blender => &[
                ("Middle", Turn),
                ("Shift + middle", Pan),
                ("Ctrl + middle", Zoom),
            ],
        }
    }
}

impl Move {
    pub fn verb(self) -> &'static str {
        match self {
            Move::Turn => "turns",
            Move::Pan => "moves",
            Move::Zoom => "zooms",
        }
    }
}

/// How the user wants to navigate: a style, and whether the wheel goes the other way round.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Nav {
    pub nav: Style,
    pub wheel_reversed: bool,
}

/// Where Ferret Studio keeps its preferences; the choice made there counts in dm3DView too.
pub fn prefs_file() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
    Some(base.join("ferret-studio/prefs.json"))
}

impl Nav {
    /// As chosen in Ferret Studio; the standard one if nothing was.
    pub fn load() -> Nav {
        prefs_file()
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Scrolling as the view should take it: up is nearer.
    pub fn wheel(&self, scroll: f32) -> f32 {
        if self.wheel_reversed { -scroll } else { scroll }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(what: &str) -> Held {
        Held {
            middle: what.to_lowercase().contains("middle"),
            right: what.to_lowercase().contains("right"),
            shift: what.contains("Shift"),
            ctrl: what.contains("Ctrl"),
        }
    }

    #[test]
    fn every_style_does_what_its_help_says() {
        for s in Style::ALL {
            for (keys, what) in s.keys() {
                assert_eq!(s.by(held(keys)), Some(*what), "{} {keys}", s.name());
            }
            // Turning and moving are always there; nothing happens without a button.
            for m in [Move::Turn, Move::Pan] {
                assert!(s.keys().iter().any(|k| k.1 == m), "{}", s.name());
            }
            assert_eq!(s.by(held("Shift Ctrl")), None);
            assert_eq!(Style::named(&s.name().to_uppercase()), Some(s));
        }
        assert_eq!(Style::named("catia"), None);
    }

    #[test]
    fn as_documented_by_the_programs() {
        use Move::*;
        for (s, keys, what) in [
            (Style::Onshape, "Ctrl + right", Some(Pan)),
            (Style::Onshape, "right", Some(Turn)),
            (Style::Fusion, "middle", Some(Pan)),
            (Style::Fusion, "Shift + middle", Some(Turn)),
            (Style::Fusion, "right", None),
            (Style::SolidWorks, "Ctrl + middle", Some(Pan)),
            (Style::Blender, "Ctrl + middle", Some(Zoom)),
            (Style::Standard, "Shift + middle", Some(Pan)),
        ] {
            assert_eq!(s.by(held(keys)), what, "{} {keys}", s.name());
        }
    }

    #[test]
    fn the_choice_is_read_among_other_preferences() {
        let n: Nav = serde_json::from_str(r#"{"zoom_pct": 115, "nav": "Onshape"}"#).unwrap();
        assert_eq!((n.nav, n.wheel_reversed), (Style::Onshape, false));
        assert_eq!(serde_json::from_str::<Nav>("{}").unwrap(), Nav::default());
        let r = Nav {
            wheel_reversed: true,
            ..n
        };
        assert_eq!((n.wheel(3.0), r.wheel(3.0)), (3.0, -3.0));
    }
}
