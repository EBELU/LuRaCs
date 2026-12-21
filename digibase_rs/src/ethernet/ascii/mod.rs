//! CONNECTIONS-32 ASCII command adapter (`DigiBaseE::send_ascii`) for Ethernet `digiBASE-E`.
//!
//! Protocol-level rejections (unrecognized command `%129001082`, invalid argument/range
//! `%131129086`, wrong argument count `%131133081`, device busy `%131135083`, stabilizer
//! active `%131136084`) return `Ok(AsciiResponse)` with `macro_code != 0`. Hardware
//! quantization warnings return `Ok(AsciiResponse)` with `macro_code == 0` and
//! `micro_code == 64` (`%000064079`). Transport and I/O failures propagate as `Err(Error)`.

mod acq;
mod helpers;
mod hv_amp;
mod io_telemetry;
mod stab_roi;
mod table;
#[cfg(test)]
mod tests;

use crate::ascii_common::{ERR_MACRO_SYNTAX, ERR_MICRO_UNRECOGNIZED, match_command, parse_line};
use crate::error::Result;
use crate::ethernet::DigiBaseE;
use crate::ethernet::protocol::{dd_cmd0, dd_cmd1};
use crate::transport::EthernetTransport;
use crate::types::{AsciiResponse, RetryPolicy};

use self::helpers::{expect_0_args, expect_0_or_1_args, map_client_err, parse_1_u32};
use self::table::{ETH_CMD_TABLE, EthAsciiCmd};

/// `SHOW_FEATURES` 128-bit mask for Ethernet `digiBASE-E`.
pub const ETHERNET_FEATURES: [u32; 4] = [0x8030_193D, 0x618B_000C, 0xA1A8_0D00, 0x0008_1008];

impl<T: EthernetTransport> DigiBaseE<T> {
    async fn dispatch_ascii(&self, command: &str) -> Result<AsciiResponse> {
        let line = match parse_line(command) {
            Ok(parsed) => parsed,
            Err(resp) => return Ok(resp),
        };
        let Some(cmd) = match_command(ETH_CMD_TABLE, &line.tokens) else {
            return Ok(AsciiResponse::error(
                ERR_MACRO_SYNTAX,
                ERR_MICRO_UNRECOGNIZED,
            ));
        };

        match cmd {
            EthAsciiCmd::NoOp => {
                if let Err(resp) = expect_0_or_1_args(&line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(None))
            }
            EthAsciiCmd::Acq(sub) => self.dispatch_acq(sub, &line).await,
            EthAsciiCmd::ModeView(sub) => self.dispatch_mode_view(sub, &line).await,
            EthAsciiCmd::Hv(sub) => self.dispatch_hv(sub, &line).await,
            EthAsciiCmd::Amp(sub) => self.dispatch_amp(sub, &line).await,
            EthAsciiCmd::Shaping(sub) => self.dispatch_shaping(sub, &line).await,
            EthAsciiCmd::Preset(sub) => self.dispatch_preset(sub, &line).await,
            EthAsciiCmd::Stab(sub) => self.dispatch_stab(sub, &line).await,
            EthAsciiCmd::Roi(sub) => self.dispatch_roi(sub, &line).await,
            EthAsciiCmd::DioGate(sub) => self.dispatch_dio_gate(sub, &line).await,
            EthAsciiCmd::Insight(sub) => self.dispatch_insight(sub, &line).await,
            EthAsciiCmd::Telemetry(sub) => self.dispatch_telemetry(sub, &line).await,
            EthAsciiCmd::Session(sub) => self.dispatch_session(sub, &line).await,
            EthAsciiCmd::PassthroughDd0(opcode) => {
                if let Err(resp) = expect_0_args(&line) {
                    return Ok(resp);
                }
                let mut inner = self.inner.lock().await;
                let (mac, mic) =
                    dd_cmd0(&mut inner.transport, opcode, RetryPolicy::NonIdempotent).await?;
                drop(inner);
                Ok(AsciiResponse::with_status(None, mac, mic))
            }
            EthAsciiCmd::PassthroughDd1(opcode) => {
                let arg0 = match parse_1_u32(&line) {
                    Ok(val) => val,
                    Err(resp) => return Ok(resp),
                };
                let mut inner = self.inner.lock().await;
                let (mac, mic) = dd_cmd1(
                    &mut inner.transport,
                    opcode,
                    arg0,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
                drop(inner);
                Ok(AsciiResponse::with_status(None, mac, mic))
            }
        }
    }

    /// Executes a CONNECTIONS-32 ASCII command against this Ethernet `digiBASE-E` client.
    ///
    /// Commands are matched case-insensitively with whitespace trimming and standard ORTEC
    /// unambiguous prefix abbreviations. Hardware commands map to the `MMCmd` register/data
    /// protocol and firmware passthrough commands (`DDCmd0`/`DDCmd1`).
    ///
    /// Protocol-level rejections (`%129001082` unrecognized, `%131129086` invalid parameter,
    /// `%131133081` wrong arg count, `%131135083` device busy, `%131136084` stabilizer active)
    /// return `Ok(AsciiResponse)` with `macro_code != 0`. Non-fatal quantization warnings
    /// return `Ok(AsciiResponse)` with `macro_code == 0, micro_code == 64` (`%000064079`).
    /// Transport and I/O errors propagate as `Err(DigiBaseError)`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::Io`](crate::error::DigiBaseError::Io),
    /// [`DigiBaseError::Timeout`](crate::error::DigiBaseError::Timeout), or
    /// [`DigiBaseError::Protocol`](crate::error::DigiBaseError::Protocol)
    /// on transport failure.
    pub async fn send_ascii(&self, command: &str) -> Result<AsciiResponse> {
        self.dispatch_ascii(command).await.or_else(map_client_err)
    }
}
