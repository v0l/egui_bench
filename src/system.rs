#[cfg(target_os = "android")]
pub mod android;

use egui::{Context, Event, FullOutput, OutputCommand, RawInput, ViewportCommand};
use std::sync::Arc;

pub trait System: Send + Sync + 'static {
    fn copy(&self, text: &str) -> Result<(), String>;
    fn paste(&self) -> Result<Option<String>, String>;
    fn open(&self, url: &str) -> Result<(), String>;
}

struct Bridge {
    system: Arc<dyn System>,
    paste_wanted: bool,
}

pub fn bridge(ctx: &Context, system: Arc<dyn System>) {
    ctx.add_plugin(Bridge { system, paste_wanted: false });
}

impl egui::Plugin for Bridge {
    fn debug_name(&self) -> &'static str {
        "egui_bench system bridge"
    }

    fn input_hook(&mut self, _ctx: &Context, input: &mut RawInput) {
        let requested = std::mem::take(&mut self.paste_wanted);
        let backend = input.events.iter().any(|e| matches!(e, Event::Paste(_)));
        if !requested && !backend {
            return;
        }
        match self.system.paste() {
            Ok(Some(text)) if !text.is_empty() => {
                input.events.retain(|e| !matches!(e, Event::Paste(_)));
                input.events.push(Event::Paste(text));
            }
            Ok(_) => log::info!("no text in the system clipboard"),
            Err(e) => log::warn!("could not read the system clipboard: {e}"),
        }
    }

    fn output_hook(&mut self, ctx: &Context, output: &mut FullOutput) {
        output.platform_output.commands.retain(|command| match command {
            OutputCommand::CopyText(text) => {
                match self.system.copy(text) {
                    Ok(()) => log::info!(
                        "copied {} characters to the system clipboard",
                        text.chars().count()
                    ),
                    Err(e) => log::warn!("could not copy to the system clipboard: {e}"),
                }
                true
            }
            OutputCommand::OpenUrl(open) => {
                match self.system.open(&open.url) {
                    Ok(()) => log::info!("handed a link to the system"),
                    Err(e) => log::warn!("could not open a link: {e}"),
                }
                false
            }
            _ => true,
        });
        for viewport in output.viewport_output.values_mut() {
            viewport.commands.retain(|command| {
                let paste = matches!(command, ViewportCommand::RequestPaste);
                self.paste_wanted |= paste;
                !paste
            });
        }
        if self.paste_wanted {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RunFrame;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        clipboard: Mutex<Option<String>>,
        opened: Mutex<Vec<String>>,
    }

    impl System for Fake {
        fn copy(&self, text: &str) -> Result<(), String> {
            *self.clipboard.lock().unwrap() = Some(text.into());
            Ok(())
        }

        fn paste(&self) -> Result<Option<String>, String> {
            Ok(self.clipboard.lock().unwrap().clone())
        }

        fn open(&self, url: &str) -> Result<(), String> {
            self.opened.lock().unwrap().push(url.into());
            Ok(())
        }
    }

    fn bridged() -> (Context, Arc<Fake>) {
        let ctx = Context::default();
        let fake = Arc::new(Fake::default());
        bridge(&ctx, fake.clone());
        (ctx, fake)
    }

    #[test]
    fn copy_and_open_link_reach_the_system() {
        let (ctx, fake) = bridged();
        let out = ctx.run_frame(Default::default(), |ui| {
            ui.ctx().copy_text("https://example.com/a".into());
            ui.ctx().open_url(egui::OpenUrl::new_tab("mailto:a@example.com"));
        });
        assert_eq!(fake.clipboard.lock().unwrap().as_deref(), Some("https://example.com/a"));
        assert_eq!(*fake.opened.lock().unwrap(), ["mailto:a@example.com"]);
        assert!(matches!(out.platform_output.commands.as_slice(), [OutputCommand::CopyText(_)]));
    }

    #[test]
    fn a_backend_paste_is_replaced_by_the_system_clipboard() {
        let (ctx, fake) = bridged();
        *fake.clipboard.lock().unwrap() = Some("newer".into());
        let input = RawInput { events: vec![Event::Paste("stale".into())], ..Default::default() };
        let mut pasted = Vec::new();
        let _ = ctx.run_frame(input, |ui| {
            ui.input(|i| pasted = i.events.clone());
        });
        assert_eq!(pasted, [Event::Paste("newer".into())]);
    }

    #[test]
    fn a_paste_request_pastes_the_system_clipboard_on_the_next_frame() {
        let (ctx, fake) = bridged();
        *fake.clipboard.lock().unwrap() = Some("from another app".into());
        let out = ctx.run_frame(Default::default(), |ui| {
            ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
        });
        assert!(
            out.viewport_output
                .values()
                .all(|v| !v.commands.contains(&ViewportCommand::RequestPaste))
        );
        let mut pasted = Vec::new();
        let mut read = |ui: &mut egui::Ui| {
            ui.input(|i| {
                pasted.extend(i.events.iter().filter_map(|e| match e {
                    Event::Paste(text) => Some(text.clone()),
                    _ => None,
                }))
            });
        };
        let _ = ctx.run_frame(Default::default(), &mut read);
        let _ = ctx.run_frame(Default::default(), &mut read);
        assert_eq!(pasted, ["from another app"]);
    }
}
