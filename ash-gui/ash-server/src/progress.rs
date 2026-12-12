//! Read-only projection of the current foreground command for checked clients.
//! One worker owns one shell session. Reading progress never consumes SSE events.
use crate::{CommandStatus, ShellEvent, ShellHandle};
use ash_core::renderer::{RenderedCell, RenderedOutput};
use serde::Serialize;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast::error::RecvError;

#[derive(Clone, Default, Serialize)]
pub struct Progress {
    block_id: usize,
    status: String,
    output: String,
    cwd: String,
    exit_code: i32,
    duration_ms: u64,
    script_engine: String,
    chunks: usize,
}

fn cell_text(cell: &RenderedCell) -> &str {
    match cell {
        RenderedCell::Text(text) | RenderedCell::Tagged { text, .. } => text,
    }
}

fn render(output: RenderedOutput) -> String {
    match output {
        RenderedOutput::Text(text) => text,
        RenderedOutput::Empty => String::new(),
        RenderedOutput::Error { message, .. } => message,
        RenderedOutput::Table { columns, rows, .. } => {
            let mut text = columns.join("  ");
            for row in rows {
                text.push('\n');
                text.push_str(&row.iter().map(cell_text).collect::<Vec<_>>().join("  "));
            }
            text
        }
        RenderedOutput::Record { fields, .. } => fields
            .iter()
            .map(|(key, value)| format!("{key}: {}", cell_text(value)))
            .collect::<Vec<_>>()
            .join("\n"),
        RenderedOutput::Code { lines, .. } => lines
            .into_iter()
            .map(|line| line.into_iter().map(|span| span.text).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n"),
        RenderedOutput::AiSuggestion { cmd, notice, .. } => format!("{cmd}\n{notice}"),
    }
}

impl Progress {
    fn update(&mut self, event: ShellEvent) {
        match event {
            ShellEvent::CommandOutput { block_id, chunk } => {
                if self.block_id != block_id || self.status != "Running" {
                    *self = Self {
                        block_id,
                        status: "Running".into(),
                        ..Self::default()
                    };
                }
                self.output.push_str(&chunk);
                self.chunks += 1;
            }
            ShellEvent::CommandResult(result) => {
                if result.block_id != self.block_id || self.status != "Running" {
                    *self = Self::default();
                }
                self.block_id = result.block_id;
                self.exit_code = result.exit_code;
                self.cwd = result.cwd;
                self.duration_ms = result.duration_ms;
                self.script_engine = result.script_engine;
                let text = render(result.output);
                // A result may repeat the complete stream, or carry only status.
                if !text.is_empty() {
                    self.output = text;
                }
                self.status = match result.status {
                    CommandStatus::Success => "Success",
                    CommandStatus::Cancelled => "Cancelled",
                    CommandStatus::Failed(reason) => {
                        if !reason.is_empty() && !self.output.contains(&reason) {
                            if !self.output.is_empty() {
                                self.output.push('\n');
                            }
                            self.output.push_str(&reason);
                        }
                        "Failed"
                    }
                }
                .into();
            }
            _ => {}
        }
    }
}

#[derive(Clone, Default)]
pub struct Monitor(Arc<Mutex<Progress>>);

impl Monitor {
    pub fn subscribe(shell: &ShellHandle) -> Self {
        let mut events = shell.subscribe();
        let monitor = Self::default();
        let writer = monitor.clone();
        std::thread::Builder::new()
            .name("ash-progress".into())
            .spawn(move || loop {
                match events.blocking_recv() {
                    Ok(event) => writer.0.lock().unwrap().update(event),
                    Err(RecvError::Lagged(count)) => {
                        let mut progress = writer.0.lock().unwrap();
                        progress.status = "StreamError".into();
                        progress.output = format!("Lost {count} shell events");
                    }
                    Err(RecvError::Closed) => break,
                }
            })
            .expect("ash-server: start progress subscriber");
        monitor
    }

    // A new client may restart its block IDs. Discard the prior terminal
    // result before submitting, including when a browser reloads the page.
    pub fn begin(&self, block_id: usize) {
        *self.0.lock().unwrap() = Progress {
            block_id,
            status: "Running".into(),
            ..Progress::default()
        };
    }

    pub fn read(&self) -> Progress {
        self.0.lock().unwrap().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CommandResult;

    #[test]
    fn streamed_result_replaces_chunks_and_isolated_failure_preserves_exit() {
        let mut progress = Progress::default();
        for chunk in ["hel", "lo"] {
            progress.update(ShellEvent::CommandOutput {
                block_id: 41,
                chunk: chunk.into(),
            });
        }
        assert_eq!(progress.status, "Running");
        assert_eq!(progress.output, "hello");
        let result = |block_id, status, output, exit_code| {
            ShellEvent::CommandResult(CommandResult {
                block_id,
                status,
                output,
                exit_code,
                script_engine: "av".into(),
                cwd: "work".into(),
                duration_ms: 12,
            })
        };
        progress.update(result(
            41,
            CommandStatus::Success,
            RenderedOutput::Text("hello".into()),
            0,
        ));
        assert_eq!((progress.output.as_str(), progress.chunks), ("hello", 2));
        assert_eq!(progress.status, "Success");
        progress.update(result(
            42,
            CommandStatus::Failed("stderr".into()),
            RenderedOutput::Empty,
            7,
        ));
        assert_eq!(progress.block_id, 42);
        assert_eq!(progress.exit_code, 7);
        assert_eq!(progress.status, "Failed");
        assert_eq!((progress.output.as_str(), progress.chunks), ("stderr", 0));
        assert_eq!(progress.script_engine, "av");
        assert_eq!(progress.cwd, "work");
        progress.update(result(
            43,
            CommandStatus::Cancelled,
            RenderedOutput::Empty,
            130,
        ));
        assert_eq!(progress.status, "Cancelled");
        assert!(progress.output.is_empty());
    }
}
