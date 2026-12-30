//! Main Menu state, prompt rendering and command dispatch helpers.

pub mod complete;
pub mod lineedit;
pub mod registry;

use std::path::PathBuf;

use crate::config::Options;
use crate::menu::lineedit::LineEditor;
use crate::util::{color, paint};

/// Menu state owned by the App.
pub struct MenuState {
    /// Line editor (moved out temporarily while handling keys).
    pub editor: LineEditor,
    /// Currently selected session.
    pub selected: Option<u32>,
    /// Last executed command line.
    pub lastcmd: String,
    /// History file path.
    pub history_path: PathBuf,
    /// History limit.
    pub histlen: usize,
    /// Stop flag set by exit.
    pub stop: bool,
    /// Whether the menu prompt is currently displayed.
    pub active: bool,
}

impl MenuState {
    /// Create the menu state and load history.
    pub fn new(options: &Options) -> Self {
        let history_path = options.basedir.join(&options.cmd_histfile);
        let mut editor = LineEditor::new();
        editor.load_history(&history_path, options.histlength);
        let mut menu = MenuState {
            editor,
            selected: None,
            lastcmd: String::new(),
            history_path,
            histlen: options.histlength,
            stop: false,
            active: false,
        };
        menu.update_prompt();
        menu
    }

    /// Set the selected session id.
    pub fn set_selected(&mut self, id: Option<u32>) {
        self.selected = id;
        self.update_prompt();
    }

    /// Rebuild the prompt for the current selection.
    pub fn update_prompt(&mut self) {
        let session_part = match self.selected {
            Some(id) => format!(
                "-({} {})",
                paint("Session", color::GREEN),
                paint(&format!("[{id}]"), color::RED)
            ),
            None => String::new(),
        };
        self.editor.set_prompt(&format!(
            "({}){}{}> ",
            paint("Penelope", color::MAGENTA),
            session_part,
            paint("", color::CYAN)
        ));
    }

    /// Persist menu history.
    pub fn save_history(&self) {
        self.editor.save_history(&self.history_path, self.histlen);
    }
}
