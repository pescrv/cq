//! Hamlib `rigctl` TCP command parser and wire formatter (default port 4532).

use thiserror::Error;

/// Default TCP port for the Hamlib `rigctl` server.
pub const DEFAULT_RIGCTL_PORT: u16 = 4532;

/// Errors emitted while parsing a `rigctl` command line.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RigctlParseError {
    #[error("empty rigctl command")]
    Empty,
    #[error("unknown rigctl command: {0}")]
    UnknownCommand(String),
    #[error("invalid argument count for `{command}`")]
    InvalidArgCount { command: String },
    #[error("invalid numeric argument `{value}` for `{command}`")]
    InvalidNumber { command: String, value: String },
}

/// Supported `rigctl` commands (short and long Hamlib forms).
#[derive(Debug, Clone, PartialEq)]
pub enum RigctlCommand {
    /// `f` / `\get_freq`
    GetFreq,
    /// `F <hz>` / `\set_freq <hz>`
    SetFreq(u64),
    /// `m` / `\get_mode`
    GetMode,
    /// `M <MODE> <PASSBAND_HZ>` / `\set_mode <MODE> <PASSBAND_HZ>`
    SetMode { mode: String, passband_hz: i32 },
    /// `M ?` / `\set_mode ?`
    QueryModes,
    /// `v` / `\get_vfo`
    GetVfo,
    /// `V <vfo>` / `\set_vfo <vfo>`
    SetVfo(String),
    /// `V ?` / `\set_vfo ?`
    QueryVfos,
    /// `\chk_vfo`
    ChkVfo,
    /// `s` / `\get_split_vfo`
    GetSplitVfo,
    /// `S <split> <tx_vfo>` / `\set_split_vfo <split> <tx_vfo>`
    SetSplitVfo { split: bool, tx_vfo: String },
    /// `l <LEVEL>` / `\get_level <LEVEL>`
    GetLevel(String),
    /// `L <LEVEL> <VAL>` / `\set_level <LEVEL> <VAL>`
    SetLevel { name: String, value: f64 },
    /// `\get_powerstat`
    GetPowerStat,
    /// `\dump_state`
    DumpState,
    /// `AOS` / `\recorder_start`
    Aos,
    /// `LOS` / `\recorder_stop`
    Los,
    /// `\start`
    Start,
    /// `\stop`
    Stop,
    /// `q` / `\quit`
    Quit,
}

/// Parse a single newline-trimmed `rigctl` TCP command line.
#[allow(clippy::too_many_lines)]
pub fn parse_rigctl_command(input: &str) -> Result<RigctlCommand, RigctlParseError> {
    let parts: Vec<&str> = input.split_whitespace().collect();
    let Some(&cmd) = parts.first() else {
        return Err(RigctlParseError::Empty);
    };

    match cmd {
        "f" | "\\get_freq" => Ok(RigctlCommand::GetFreq),
        "F" | "\\set_freq" => {
            if parts.len() != 2 {
                return Err(RigctlParseError::InvalidArgCount {
                    command: cmd.to_string(),
                });
            }
            let freq = parts[1]
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| v.round() as u64)
                .ok_or_else(|| RigctlParseError::InvalidNumber {
                    command: cmd.to_string(),
                    value: parts[1].to_string(),
                })?;
            Ok(RigctlCommand::SetFreq(freq))
        }
        "m" | "\\get_mode" => Ok(RigctlCommand::GetMode),
        "M" | "\\set_mode" => {
            if parts.len() >= 2 && parts[1] == "?" {
                return Ok(RigctlCommand::QueryModes);
            }
            if parts.len() != 3 {
                return Err(RigctlParseError::InvalidArgCount {
                    command: cmd.to_string(),
                });
            }
            let passband_hz =
                parts[2]
                    .parse::<i32>()
                    .map_err(|_| RigctlParseError::InvalidNumber {
                        command: cmd.to_string(),
                        value: parts[2].to_string(),
                    })?;
            Ok(RigctlCommand::SetMode {
                mode: parts[1].to_string(),
                passband_hz,
            })
        }
        "v" | "\\get_vfo" => Ok(RigctlCommand::GetVfo),
        "V" | "\\set_vfo" => {
            if parts.len() != 2 {
                return Err(RigctlParseError::InvalidArgCount {
                    command: cmd.to_string(),
                });
            }
            if parts[1] == "?" {
                Ok(RigctlCommand::QueryVfos)
            } else {
                Ok(RigctlCommand::SetVfo(parts[1].to_string()))
            }
        }
        "\\chk_vfo" | "chk_vfo" => Ok(RigctlCommand::ChkVfo),
        "s" | "\\get_split_vfo" => Ok(RigctlCommand::GetSplitVfo),
        "S" | "\\set_split_vfo" => {
            if parts.len() != 3 {
                return Err(RigctlParseError::InvalidArgCount {
                    command: cmd.to_string(),
                });
            }
            let split = match parts[1] {
                "0" => false,
                "1" => true,
                other => {
                    return Err(RigctlParseError::InvalidNumber {
                        command: cmd.to_string(),
                        value: other.to_string(),
                    })
                }
            };
            Ok(RigctlCommand::SetSplitVfo {
                split,
                tx_vfo: parts[2].to_string(),
            })
        }
        "l" | "\\get_level" => {
            if parts.len() != 2 {
                return Err(RigctlParseError::InvalidArgCount {
                    command: cmd.to_string(),
                });
            }
            Ok(RigctlCommand::GetLevel(parts[1].to_string()))
        }
        "L" | "\\set_level" => {
            if parts.len() != 3 {
                return Err(RigctlParseError::InvalidArgCount {
                    command: cmd.to_string(),
                });
            }
            let value = parts[2]
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| RigctlParseError::InvalidNumber {
                    command: cmd.to_string(),
                    value: parts[2].to_string(),
                })?;
            Ok(RigctlCommand::SetLevel {
                name: parts[1].to_string(),
                value,
            })
        }
        "\\get_powerstat" => Ok(RigctlCommand::GetPowerStat),
        "\\dump_state" => Ok(RigctlCommand::DumpState),
        "AOS" | "\\recorder_start" => Ok(RigctlCommand::Aos),
        "LOS" | "\\recorder_stop" => Ok(RigctlCommand::Los),
        "\\start" => Ok(RigctlCommand::Start),
        "\\stop" => Ok(RigctlCommand::Stop),
        "q" | "\\quit" => Ok(RigctlCommand::Quit),
        other => Err(RigctlParseError::UnknownCommand(other.to_string())),
    }
}

/// Wire response produced by a `rigctl` server implementation.
#[derive(Debug, Clone, PartialEq)]
pub enum RigctlResponse {
    /// `RPRT <code>\n` (`0` = OK, positive = error code).
    Report(i32),
    /// `<freq_hz>\n`.
    Frequency(u64),
    /// `<mode>\n<passband_hz>\n`.
    Mode { mode: String, passband_hz: i32 },
    /// Space-separated list of supported modes terminated by `\n`.
    ModesList(String),
    /// `<vfo>\n`.
    Vfo(String),
    /// `CHKVFO 0\n` or `CHKVFO 1\n`.
    ChkVfo(bool),
    /// `<0|1>\n<tx_vfo>\n`.
    SplitVfo { split: bool, tx_vfo: String },
    /// Numeric level response (`l STRENGTH`, `l SQL`, etc.).
    Level(f64),
    /// Power state (`0` = off, `1` = on).
    PowerStat(u8),
    /// Raw multi-line payload (e.g. `\dump_state`).
    Raw(String),
}

impl RigctlResponse {
    /// Format as newline-terminated Hamlib wire text.
    pub fn format_wire(&self) -> String {
        match self {
            Self::Report(code) => format!("RPRT {code}\n"),
            Self::Frequency(hz) => format!("{hz}\n"),
            Self::Mode { mode, passband_hz } => format!("{mode}\n{passband_hz}\n"),
            Self::ModesList(list) => {
                if list.ends_with('\n') {
                    list.clone()
                } else {
                    format!("{list}\n")
                }
            }
            Self::Vfo(name) => format!("{name}\n"),
            Self::ChkVfo(enabled) => format!("CHKVFO {}\n", u8::from(*enabled)),
            Self::SplitVfo { split, tx_vfo } => format!("{}\n{tx_vfo}\n", u8::from(*split)),
            Self::Level(val) => format!("{val:.2}\n"),
            Self::PowerStat(stat) => format!("{stat}\n"),
            Self::Raw(text) => {
                if text.ends_with('\n') {
                    text.clone()
                } else {
                    format!("{text}\n")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_core_rigctl_commands() {
        assert_eq!(parse_rigctl_command("f").unwrap(), RigctlCommand::GetFreq);
        assert_eq!(
            parse_rigctl_command("\\get_freq").unwrap(),
            RigctlCommand::GetFreq
        );
        assert_eq!(
            parse_rigctl_command("F 145500000").unwrap(),
            RigctlCommand::SetFreq(145_500_000)
        );
        assert_eq!(parse_rigctl_command("m").unwrap(), RigctlCommand::GetMode);
        assert_eq!(
            parse_rigctl_command("M FM 12500").unwrap(),
            RigctlCommand::SetMode {
                mode: "FM".to_string(),
                passband_hz: 12_500,
            }
        );
        assert_eq!(
            parse_rigctl_command("M ?").unwrap(),
            RigctlCommand::QueryModes
        );
        assert_eq!(parse_rigctl_command("v").unwrap(), RigctlCommand::GetVfo);
        assert_eq!(
            parse_rigctl_command("l STRENGTH").unwrap(),
            RigctlCommand::GetLevel("STRENGTH".to_string())
        );
        assert_eq!(
            parse_rigctl_command("\\chk_vfo").unwrap(),
            RigctlCommand::ChkVfo
        );
        assert_eq!(parse_rigctl_command("q").unwrap(), RigctlCommand::Quit);
        assert_eq!(parse_rigctl_command("AOS").unwrap(), RigctlCommand::Aos);
        assert_eq!(parse_rigctl_command("LOS").unwrap(), RigctlCommand::Los);
    }

    #[test]
    fn formats_rigctl_responses() {
        assert_eq!(RigctlResponse::Report(0).format_wire(), "RPRT 0\n");
        assert_eq!(
            RigctlResponse::Frequency(145_500_000).format_wire(),
            "145500000\n"
        );
        assert_eq!(
            RigctlResponse::Mode {
                mode: "FM".to_string(),
                passband_hz: 12_500,
            }
            .format_wire(),
            "FM\n12500\n"
        );
        assert_eq!(RigctlResponse::Vfo("VFO".into()).format_wire(), "VFO\n");
        assert_eq!(RigctlResponse::ChkVfo(false).format_wire(), "CHKVFO 0\n");
        assert_eq!(
            RigctlResponse::SplitVfo {
                split: false,
                tx_vfo: "VFOA".into()
            }
            .format_wire(),
            "0\nVFOA\n"
        );
        assert_eq!(RigctlResponse::Level(-42.5).format_wire(), "-42.50\n");
    }

    #[test]
    fn rejects_invalid_rigctl_lines() {
        assert_eq!(parse_rigctl_command("   "), Err(RigctlParseError::Empty));
        assert!(matches!(
            parse_rigctl_command("F not_a_num"),
            Err(RigctlParseError::InvalidNumber { .. })
        ));
        assert!(matches!(
            parse_rigctl_command("M FM"),
            Err(RigctlParseError::InvalidArgCount { .. })
        ));
        assert!(matches!(
            parse_rigctl_command("Z"),
            Err(RigctlParseError::UnknownCommand(_))
        ));
    }
}
