//! Virtual environment / Conda indicator module (PLAN-105).

use crate::prompt::module::{PromptModule, PromptSegment, SegmentStyle};
use auto_shell::prompt::context::AshContext;
use nu_ansi_term::Color;

pub struct VenvModule {
    style: SegmentStyle,
}

impl VenvModule {
    pub fn new(_config: &auto_shell::prompt::config::AshConfig) -> Self {
        Self {
            style: SegmentStyle {
                fg: Some(Color::Green),
                bold: true,
                ..Default::default()
            },
        }
    }
}

impl PromptModule for VenvModule {
    fn name(&self) -> &str {
        "venv"
    }

    fn render(&self, ctx: &AshContext) -> Option<PromptSegment> {
        let name = ctx.venv_name.as_deref()?.trim();
        if name.is_empty() {
            return None;
        }
        Some(PromptSegment::new(format!("({name}) "), self.style.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use auto_shell::prompt::config::AshConfig;
    use std::path::PathBuf;

    #[test]
    fn plan105_venv_module_renders_badge() {
        let module = VenvModule::new(&AshConfig::default());
        let ctx_none = AshContext::new(
            PathBuf::from("/tmp"),
            PathBuf::from("/home"),
            None,
            None,
            AshConfig::default(),
        );
        assert!(module.render(&ctx_none).is_none());

        let ctx_some = ctx_none.with_venv_name(Some(".venv".to_string()));
        let seg = module.render(&ctx_some).expect("should render venv badge");
        assert_eq!(seg.content, "(.venv) ");
    }
}
