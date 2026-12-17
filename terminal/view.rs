// Included in the native viewer module for the browser build. Use the
// shared keyboard grammar, actions, search, table and detail panes.
pub(crate) struct Browser {
    app: App,
    inventory: Inventory,
}

impl App {
    // Imported snapshots are already bounded by the host. Keep every row searchable.
    fn read(&mut self, inventory: &Inventory) -> Result<()> {
        self.rows.clone_from(match self.view {
            1 => &inventory.files,
            2 => &inventory.plans,
            _ => &inventory.activity,
        });
        self.select(self.selected());
        Ok(())
    }
}

impl Browser {
    pub(crate) fn new(data: Value) -> Self {
        let inventory = Inventory::new(data);
        let mut app = App::new(inventory.root.clone(), None);
        app.view = if !inventory.files.is_empty() {
            1
        } else if !inventory.activity.is_empty() || inventory.plans.is_empty() {
            0
        } else {
            2
        };
        let mut viewer = Self { app, inventory };
        viewer.reload();
        viewer
    }

    fn reload(&mut self) {
        self.app.root.clone_from(&self.inventory.root);
        self.app.note = None;
        if let Err(error) = self.app.read(&self.inventory) {
            self.app.note = Some(error.to_string());
        }
    }

    pub(crate) fn update(&mut self, data: Value) {
        self.inventory = Inventory::new(data);
        self.reload();
    }

    pub(crate) fn key(&mut self, key: KeyEvent, _: u16) -> bool {
        let app = &mut self.app;
        match &mut app.mode {
            Mode::Help => app.mode = Mode::Normal,
            Mode::GoTo(_) => {
                if let Err(error) = app.go_to_key(key.code, &self.inventory) {
                    app.note = Some(error.to_string());
                }
            }
            Mode::Find(text) => match key.code {
                KeyCode::Enter => {
                    app.query = std::mem::take(text);
                    app.mode = Mode::Normal;
                    app.find(true);
                }
                KeyCode::Esc => app.mode = Mode::Normal,
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(ch) => text.push(ch),
                _ => {}
            },
            Mode::Normal => {
                if let Some(action) = app.keys.press(key) {
                    match app.act(action, &self.inventory) {
                        Ok(quit) => return quit,
                        Err(error) => app.note = Some(error.to_string()),
                    }
                }
            }
        }
        false
    }

    pub(crate) fn draw(&mut self, frame: &mut Frame) {
        draw(frame, &mut self.app, &Theme::catppuccin_mocha());
    }

    pub(crate) fn effect(&mut self) -> Value {
        Value::Null
    }
}
