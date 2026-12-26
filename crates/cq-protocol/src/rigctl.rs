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

/// 2^64 is exact in IEEE-754 f64; anything rounding to >= 2^64 would saturate on `as u64`.
const MAX_FREQ_F64_EXCLUSIVE: f64 = 18_446_744_073_709_551_616.0;

/// Parse a single newline-trimmed `rigctl` TCP command line.
#[allow(clippy::too_many_lines)]
pub fn parse_rigctl_command(input: &str) -> Result<RigctlCommand, RigctlParseError> {
    let parts: Vec<&str> = input.split_whitespace().collect();
    let Some(&cmd) = parts.first() else {
        return Err(RigctlParseError::Empty);
    };

    match cmd {
        "f" | "\\get_freq" => {
            require_arg_count(&parts, 1, cmd)?;
            Ok(RigctlCommand::GetFreq)
        }
        "F" | "\\set_freq" => {
            require_arg_count(&parts, 2, cmd)?;
            let raw = parts[1]
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .ok_or_else(|| RigctlParseError::InvalidNumber {
                    command: cmd.to_string(),
                    value: parts[1].to_string(),
                })?;
            let rounded = raw.round();
            if !rounded.is_finite() || rounded < 0.0 || rounded >= MAX_FREQ_F64_EXCLUSIVE {
                return Err(RigctlParseError::InvalidNumber {
                    command: cmd.to_string(),
                    value: parts[1].to_string(),
                });
            }
            Ok(RigctlCommand::SetFreq(rounded as u64))
        }
        "m" | "\\get_mode" => {
            require_arg_count(&parts, 1, cmd)?;
            Ok(RigctlCommand::GetMode)
        }
        "M" | "\\set_mode" => {
            if parts.len() >= 2 && parts[1] == "?" {
                require_arg_count(&parts, 2, cmd)?;
                return Ok(RigctlCommand::QueryModes);
            }
            require_arg_count(&parts, 3, cmd)?;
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
        "v" | "\\get_vfo" => {
            require_arg_count(&parts, 1, cmd)?;
            Ok(RigctlCommand::GetVfo)
        }
        "V" | "\\set_vfo" => {
            require_arg_count(&parts, 2, cmd)?;
            if parts[1] == "?" {
                Ok(RigctlCommand::QueryVfos)
            } else {
                Ok(RigctlCommand::SetVfo(parts[1].to_string()))
            }
        }
        "\\chk_vfo" | "chk_vfo" => {
            require_arg_count(&parts, 1, cmd)?;
            Ok(RigctlCommand::ChkVfo)
        }
        "s" | "\\get_split_vfo" => {
            require_arg_count(&parts, 1, cmd)?;
            Ok(RigctlCommand::GetSplitVfo)
        }
        "S" | "\\set_split_vfo" => {
            require_arg_count(&parts, 3, cmd)?;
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
            require_arg_count(&parts, 2, cmd)?;
            Ok(RigctlCommand::GetLevel(parts[1].to_string()))
        }
        "L" | "\\set_level" => {
            require_arg_count(&parts, 3, cmd)?;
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
        "\\get_powerstat" => {
            require_arg_count(&parts, 1, cmd)?;
            Ok(RigctlCommand::GetPowerStat)
        }
        "\\dump_state" => {
            require_arg_count(&parts, 1, cmd)?;
            Ok(RigctlCommand::DumpState)
        }
        "AOS" | "\\recorder_start" => {
            require_arg_count(&parts, 1, cmd)?;
            Ok(RigctlCommand::Aos)
        }
        "LOS" | "\\recorder_stop" => {
            require_arg_count(&parts, 1, cmd)?;
            Ok(RigctlCommand::Los)
        }
        "\\start" => {
            require_arg_count(&parts, 1, cmd)?;
            Ok(RigctlCommand::Start)
        }
        "\\stop" => {
            require_arg_count(&parts, 1, cmd)?;
            Ok(RigctlCommand::Stop)
        }
        "q" | "\\quit" => {
            require_arg_count(&parts, 1, cmd)?;
            Ok(RigctlCommand::Quit)
        }
        other => Err(RigctlParseError::UnknownCommand(other.to_string())),
    }
}

fn require_arg_count(parts: &[&str], expected: usize, cmd: &str) -> Result<(), RigctlParseError> {
    if parts.len() != expected {
        return Err(RigctlParseError::InvalidArgCount {
            command: cmd.to_string(),
        });
    }
    Ok(())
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

    #[test]
    fn rejects_extreme_non_finite_and_extra_argument_rigctl_lines() {
        // Non-finite, negative, sub-zero rounding, and u64-overflowing frequencies.
        for bad_freq in [
            "F NaN",
            "F nan",
            "F inf",
            "F -inf",
            "F -1",
            "F -0.4",
            "F 1e30",
            "F 18446744073709551616",
            "\\set_freq 1e100",
            "F 145500000 extra",
        ] {
            assert!(
                parse_rigctl_command(bad_freq).is_err(),
                "expected error for `{bad_freq}`"
            );
        }

        // Largest exact f64 strictly below 2^64 parses without saturating.
        assert_eq!(
            parse_rigctl_command("F 18446744073709549568").unwrap(),
            RigctlCommand::SetFreq(18_446_744_073_709_549_568)
        );
        assert_eq!(
            parse_rigctl_command("F 0").unwrap(),
            RigctlCommand::SetFreq(0)
        );
        assert_eq!(
            parse_rigctl_command("F 145500000.6").unwrap(),
            RigctlCommand::SetFreq(145_500_001)
        );

        // Passband bounds and overflow.
        assert_eq!(
            parse_rigctl_command("M FM -1").unwrap(),
            RigctlCommand::SetMode {
                mode: "FM".to_string(),
                passband_hz: -1,
            }
        );
        assert!(matches!(
            parse_rigctl_command("M FM 2147483648"),
            Err(RigctlParseError::InvalidNumber { .. })
        ));
        assert!(matches!(
            parse_rigctl_command("M ? extra"),
            Err(RigctlParseError::InvalidArgCount { .. })
        ));

        // Zero-arg commands reject trailing unexpected tokens.
        for bad_zero_arg in [
            "f 1",
            "\\get_freq 1",
            "m FM",
            "\\get_mode extra",
            "v VFOA",
            "\\chk_vfo 1",
            "s 0",
            "\\get_powerstat 1",
            "\\dump_state 1",
            "AOS now",
            "LOS now",
            "\\start 1",
            "\\stop 1",
            "q now",
            "\\quit now",
        ] {
            assert!(
                matches!(
                    parse_rigctl_command(bad_zero_arg),
                    Err(RigctlParseError::InvalidArgCount { .. })
                ),
                "expected InvalidArgCount for `{bad_zero_arg}`"
            );
        }

        // Split flag and level value validation.
        assert!(matches!(
            parse_rigctl_command("S 2 VFOA"),
            Err(RigctlParseError::InvalidNumber { .. })
        ));
        for bad_level in ["L SQL NaN", "L SQL inf", "L SQL -inf", "L SQL", "L SQL 1 2"] {
            assert!(
                parse_rigctl_command(bad_level).is_err(),
                "expected error for `{bad_level}`"
            );
        }
        assert_eq!(
            parse_rigctl_command("L SQL -42.5").unwrap(),
            RigctlCommand::SetLevel {
                name: "SQL".to_string(),
                value: -42.5,
            }
        );
    }

    #[test]
    fn formats_modes_list_and_raw_with_single_trailing_newline() {
        assert_eq!(
            RigctlResponse::ModesList("FM AM".to_string()).format_wire(),
            "FM AM\n"
        );
        assert_eq!(
            RigctlResponse::ModesList("FM AM\n".to_string()).format_wire(),
            "FM AM\n"
        );
        assert_eq!(RigctlResponse::Raw("1".to_string()).format_wire(), "1\n");
        assert_eq!(RigctlResponse::Raw("1\n".to_string()).format_wire(), "1\n");
        assert_eq!(RigctlResponse::PowerStat(1).format_wire(), "1\n");
    }
}
