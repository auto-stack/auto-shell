//! First-class value type commands: `bytes` (Binary) and `range` (Range) (PLAN-094 T-02).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::pipeline::{AtomPipeline, AtomType};
use auto_val::{Array, Value};
use miette::Result;

pub struct BytesCommand;

impl Command for BytesCommand {
    fn name(&self) -> &str {
        "bytes"
    }

    fn signature(&self) -> Signature {
        Signature::new("bytes", "Inspect, slice, and convert binary/byte data")
            .required(
                "subcommand",
                "length | slice | hex | from-hex | starts-with | ends-with | contains",
            )
            .optional("arg1", "Subcommand argument")
            .optional("arg2", "Optional end index")
            .flag("utf8", "Decode slice/from-hex as UTF-8 string")
            .flag("compact", "Emit compact lowercase hex without spaces")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let sub = args
            .first()
            .ok_or_else(|| miette::miette!("bytes: subcommand is required"))?;
        let data = extract_bytes(input)?;

        match sub {
            "length" | "len" => Ok(AtomPipeline::atom(
                Value::I64(data.len() as i64),
                AtomType::CountResult,
            )),
            "slice" => {
                let start_raw: isize = args
                    .get_positional(1)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| miette::miette!("bytes slice: start index required"))?;
                let len = data.len() as isize;
                let start = if start_raw < 0 {
                    (len + start_raw).max(0) as usize
                } else {
                    (start_raw as usize).min(data.len())
                };
                let end = if let Some(e_str) = args.get_positional(2) {
                    let e_raw: isize = e_str
                        .parse()
                        .map_err(|_| miette::miette!("bytes slice: invalid end '{}'", e_str))?;
                    if e_raw < 0 {
                        (len + e_raw).max(0) as usize
                    } else {
                        (e_raw as usize).min(data.len())
                    }
                } else {
                    data.len()
                };
                let slice = if start <= end { &data[start..end] } else { &[] };
                if args.has_flag("utf8") {
                    Ok(AtomPipeline::atom(
                        Value::str(&*String::from_utf8_lossy(slice)),
                        AtomType::Text,
                    ))
                } else {
                    Ok(AtomPipeline::atom(
                        Value::str(&hex_compact(slice)),
                        AtomType::Text,
                    ))
                }
            }
            "hex" => {
                let out = if args.has_flag("compact") {
                    hex_compact(&data)
                } else {
                    hex_dump(&data)
                };
                Ok(AtomPipeline::atom(Value::str(&out), AtomType::Text))
            }
            "from-hex" => {
                let hex_str = if let Some(arg) = args.get_positional(1) {
                    arg.clone()
                } else {
                    String::from_utf8_lossy(&data).into_owned()
                };
                let decoded = decode_hex(&hex_str)?;
                if args.has_flag("utf8") {
                    Ok(AtomPipeline::atom(
                        Value::str(&*String::from_utf8_lossy(&decoded)),
                        AtomType::Text,
                    ))
                } else if let Ok(s) = std::str::from_utf8(&decoded) {
                    Ok(AtomPipeline::atom(Value::str(s), AtomType::Text))
                } else {
                    let arr: Vec<Value> = decoded.into_iter().map(|b| Value::I64(b as i64)).collect();
                    Ok(AtomPipeline::atom(
                        Value::Array(Array::from_vec(arr)),
                        AtomType::Table,
                    ))
                }
            }
            "starts-with" | "ends-with" | "contains" => {
                let pat = args
                    .get_positional(1)
                    .ok_or_else(|| miette::miette!("bytes {sub}: pattern is required"))?
                    .as_bytes();
                let ok = match sub {
                    "starts-with" => data.starts_with(pat),
                    "ends-with" => data.ends_with(pat),
                    "contains" => {
                        if pat.is_empty() {
                            true
                        } else {
                            data.windows(pat.len()).any(|w| w == pat)
                        }
                    }
                    _ => false,
                };
                Ok(AtomPipeline::atom(Value::Bool(ok), AtomType::CountResult))
            }
            other => miette::bail!("bytes: unknown subcommand '{}'", other),
        }
    }
}

fn extract_bytes(input: AtomPipeline) -> Result<Vec<u8>> {
    match input {
        AtomPipeline::Atom(a) => match a.value {
            Value::Str(s) => Ok(s.as_bytes().to_vec()),
            Value::Array(arr) => {
                let mut bytes = Vec::with_capacity(arr.len());
                for v in arr.iter() {
                    match v {
                        Value::Byte(b) => bytes.push(*b),
                        Value::Int(n) => bytes.push((*n).clamp(0, 255) as u8),
                        Value::I64(n) => bytes.push((*n).clamp(0, 255) as u8),
                        other => bytes.extend_from_slice(other.to_string().as_bytes()),
                    }
                }
                Ok(bytes)
            }
            other => Ok(other.to_string().into_bytes()),
        },
        AtomPipeline::Text(t) => Ok(t.into_bytes()),
        AtomPipeline::ExternalStream(es) => Ok(es.read_all().unwrap_or_default().into_bytes()),
        AtomPipeline::Empty => Ok(Vec::new()),
        _ => miette::bail!("bytes: unsupported pipeline input"),
    }
}

fn hex_compact(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn hex_dump(bytes: &[u8]) -> String {
    let mut lines = Vec::new();
    for (i, chunk) in bytes.chunks(16).enumerate() {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        let ascii: String = chunk
            .iter()
            .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' })
            .collect();
        lines.push(format!("{:08x}  {:<47}  |{}|", i * 16, hex.join(" "), ascii));
    }
    lines.join("\n")
}

fn decode_hex(input: &str) -> Result<Vec<u8>> {
    let cleaned: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':' && *c != '-')
        .collect();
    if !cleaned.is_ascii() {
        miette::bail!("bytes from-hex: invalid non-ASCII hex character");
    }
    if cleaned.len() % 2 != 0 {
        miette::bail!("bytes from-hex: odd number of hex digits");
    }
    let mut out = Vec::with_capacity(cleaned.len() / 2);
    for pair in cleaned.as_bytes().chunks_exact(2) {
        let hex = std::str::from_utf8(pair).unwrap();
        let byte = u8::from_str_radix(hex, 16)
            .map_err(|e| miette::miette!("bytes from-hex: invalid hex '{}': {}", hex, e))?;
        out.push(byte);
    }
    Ok(out)
}

pub struct RangeCommand;

impl Command for RangeCommand {
    fn name(&self) -> &str {
        "range"
    }

    fn signature(&self) -> Signature {
        Signature::new("range", "Generate a numeric range or slice pipeline items by start..end")
            .required("spec", "Range specification (e.g. 1..5, 1..=5, 0..10)")
            .option_with_short("step", 's', "Step increment (default: 1 or -1)")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let spec = args
            .first()
            .ok_or_else(|| miette::miette!("range: start..end specification is required"))?;
        let (inclusive, left, right) = if let Some((l, r)) = spec.split_once("..=") {
            (true, l, r)
        } else if let Some((l, r)) = spec.split_once("..") {
            (false, l, r)
        } else {
            miette::bail!("range: expected 'start..end' or 'start..=end', got '{}'", spec);
        };

        let start: i64 = left
            .trim()
            .parse()
            .map_err(|_| miette::miette!("range: invalid start '{}'", left))?;
        let end: i64 = right
            .trim()
            .parse()
            .map_err(|_| miette::miette!("range: invalid end '{}'", right))?;

        match input {
            AtomPipeline::Empty => {
                let default_step = if start <= end { 1 } else { -1 };
                let step: i64 = match args.get_option("step") {
                    Some(s) => s
                        .parse()
                        .map_err(|_| miette::miette!("range: invalid --step '{}'", s))?,
                    None => default_step,
                };
                if step == 0 {
                    miette::bail!("range: step cannot be 0");
                }
                let mut items = Vec::new();
                let mut cur = start;
                while (step > 0 && (cur < end || (inclusive && cur == end)))
                    || (step < 0 && (cur > end || (inclusive && cur == end)))
                {
                    items.push(Value::I64(cur));
                    match cur.checked_add(step) {
                        Some(next) => cur = next,
                        None => break,
                    }
                    if items.len() > 1_000_000 {
                        miette::bail!("range: generated sequence exceeds 1,000,000 items");
                    }
                }
                Ok(AtomPipeline::atom(
                    Value::Array(Array::from_vec(items)),
                    AtomType::Table,
                ))
            }
            AtomPipeline::Atom(a) => match a.value {
                Value::Array(arr) => {
                    let s_idx = start.max(0) as usize;
                    let e_raw = if inclusive { end.saturating_add(1) } else { end };
                    let e_idx = (e_raw.max(0) as usize).min(arr.len());
                    let sliced: Vec<Value> = if s_idx < e_idx {
                        arr.iter().skip(s_idx).take(e_idx - s_idx).cloned().collect()
                    } else {
                        Vec::new()
                    };
                    Ok(AtomPipeline::atom(
                        Value::Array(Array::from_vec(sliced)),
                        a.atom_type,
                    ))
                }
                _ => miette::bail!("range: pipeline input must be a list/table"),
            },
            AtomPipeline::Stream(mut stream) => {
                let items: Vec<Value> = stream.collect_remaining().into_iter().map(|a| a.value).collect();
                let s_idx = start.max(0) as usize;
                let e_raw = if inclusive { end.saturating_add(1) } else { end };
                let e_idx = (e_raw.max(0) as usize).min(items.len());
                let sliced = if s_idx < e_idx {
                    items[s_idx..e_idx].to_vec()
                } else {
                    Vec::new()
                };
                Ok(AtomPipeline::atom(
                    Value::Array(Array::from_vec(sliced)),
                    AtomType::Table,
                ))
            }
            AtomPipeline::Text(t) => {
                let lines: Vec<Value> = t.lines().map(Value::str).collect();
                let s_idx = start.max(0) as usize;
                let e_raw = if inclusive { end.saturating_add(1) } else { end };
                let e_idx = (e_raw.max(0) as usize).min(lines.len());
                let sliced = if s_idx < e_idx {
                    lines[s_idx..e_idx].to_vec()
                } else {
                    Vec::new()
                };
                Ok(AtomPipeline::atom(
                    Value::Array(Array::from_vec(sliced)),
                    AtomType::Table,
                ))
            }
            _ => miette::bail!("range: unsupported pipeline input"),
        }
    }
}
