use crate::cmd::{Command, Signature};
use crate::cmd::ShellContext;
use ash_core::pipeline::AtomPipeline;
use miette::Result;

pub struct CdCommand;

impl Command for CdCommand {
    fn name(&self) -> &str {
        "cd"
    }

    fn signature(&self) -> Signature {
        Signature::new("cd", "Change directory").optional("path", "Directory path")
    }

    fn run_atom(
        &self,
        args: &crate::cmd::parser::ParsedArgs,
        _input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let path = args.positionals.get(0).map(|s| s.as_str()).unwrap_or("~");
        shell.cd(path).map(|_| AtomPipeline::empty())
    }
}
