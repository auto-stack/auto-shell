//! `random` command — OS CSPRNG hex tokens, UUID v4, and bounded integers (Design 044 / PLAN-113).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::Value;
use miette::Result;

use super::hash::to_hex;

pub struct RandomCommand;

fn fill_random(buf: &mut [u8]) -> Result<()> {
    getrandom::getrandom(buf).map_err(|e| miette::miette!("random: OS CSPRNG failed: {e}"))
}

fn random_hex(nbytes: usize) -> Result<String> {
    if nbytes == 0 || nbytes > 4096 {
        miette::bail!("random hex: byte count must be between 1 and 4096 (got {nbytes})");
    }
    let mut buf = vec![0u8; nbytes];
    fill_random(&mut buf)?;
    Ok(to_hex(&buf))
}

fn random_uuid_v4() -> Result<String> {
    let mut b = [0u8; 16];
    fill_random(&mut b)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    ))
}

fn random_int(min: i64, max: i64) -> Result<i64> {
    if min > max {
        miette::bail!("random int: min ({min}) must be <= max ({max})");
    }
    if min == max {
        return Ok(min);
    }
    let span = (max as i128 - min as i128) as u128 + 1;
    let mut buf = [0u8; 16];
    let zone = u128::MAX - (u128::MAX % span);
    loop {
        fill_random(&mut buf)?;
        let candidate = u128::from_le_bytes(buf);
        if candidate < zone {
            let offset = (candidate % span) as i128;
            return Ok((min as i128 + offset) as i64);
        }
    }
}

impl Command for RandomCommand {
    fn name(&self) -> &str {
        "random"
    }

    fn signature(&self) -> Signature {
        Signature::new("random", "Generate cryptographically secure random values")
            .required("kind", "Generator kind: hex | uuid | int")
            .optional("arg1", "Byte count for hex (default 32), or min for int")
            .optional("arg2", "Max (inclusive) for int")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        _input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let kind = args
            .first()
            .ok_or_else(|| miette::miette!("random: missing kind (hex | uuid | int)"))?;

        match kind.to_ascii_lowercase().as_str() {
            "hex" => {
                let nbytes = match args.get_positional(1) {
                    Some(raw) => raw
                        .parse::<usize>()
                        .map_err(|_| miette::miette!("random hex: invalid byte count '{raw}'"))?,
                    None => 32,
                };
                let hex = random_hex(nbytes)?;
                Ok(AtomPipeline::from_atom(Atom::new(
                    Value::str(&hex),
                    AtomType::Text,
                )))
            }
            "uuid" => {
                let uuid = random_uuid_v4()?;
                Ok(AtomPipeline::from_atom(Atom::new(
                    Value::str(&uuid),
                    AtomType::Text,
                )))
            }
            "int" => {
                let min_s = args
                    .get_positional(1)
                    .ok_or_else(|| miette::miette!("random int: missing <min> <max>"))?;
                let max_s = args
                    .get_positional(2)
                    .ok_or_else(|| miette::miette!("random int: missing <max>"))?;
                let min = min_s
                    .parse::<i64>()
                    .map_err(|_| miette::miette!("random int: invalid min '{min_s}'"))?;
                let max = max_s
                    .parse::<i64>()
                    .map_err(|_| miette::miette!("random int: invalid max '{max_s}'"))?;
                let value = random_int(min, max)?;
                Ok(AtomPipeline::from_atom(Atom::new(
                    Value::str(&value.to_string()),
                    AtomType::Text,
                )))
            }
            other => miette::bail!("random: unknown kind '{other}'. Use: hex, uuid, int"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;

    fn run(raw: &[&str]) -> Result<String> {
        let mut shell = Shell::new();
        let sig = RandomCommand.signature();
        let owned: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
        let parsed = crate::cmd::parser::parse_args(&sig, &owned)?;
        let out = RandomCommand.run_atom(&parsed, AtomPipeline::Empty, &mut shell)?;
        Ok(match out {
            AtomPipeline::Atom(a) => a.value.to_astr().to_string(),
            _ => panic!("unexpected non-atom output"),
        })
    }

    #[test]
    fn random_hex_uuid_and_int() {
        let h32 = run(&["hex"]).unwrap();
        assert_eq!(h32.len(), 64);
        assert!(h32.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        let h16 = run(&["hex", "16"]).unwrap();
        assert_eq!(h16.len(), 32);
        assert!(run(&["hex", "0"]).is_err());
        assert!(run(&["hex", "4097"]).is_err());

        let u1 = run(&["uuid"]).unwrap();
        let u2 = run(&["uuid"]).unwrap();
        assert_ne!(u1, u2);
        let parts: Vec<&str> = u1.split('-').collect();
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), vec![8, 4, 4, 4, 12]);
        assert!(parts[2].starts_with('4'));
        assert!(matches!(parts[3].chars().next(), Some('8' | '9' | 'a' | 'b')));

        assert_eq!(run(&["int", "7", "7"]).unwrap(), "7");
        for _ in 0..30 {
            let n: i64 = run(&["int", "-5", "10"]).unwrap().parse().unwrap();
            assert!((-5..=10).contains(&n));
        }
        assert!(run(&["int", "10", "5"]).is_err());
        assert!(run(&["bogus"]).is_err());
    }
}
