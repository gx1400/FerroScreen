// SPDX-License-Identifier: GPL-3.0-or-later
//! `ferroscreend`: the loopback helper between the screen's kiosk browser and
//! `FerroSpot` (#9). This part loads and validates the config file; the key
//! source, `--check-config` and the listener follow in the next parts of #9,
//! the proxy itself with #10.

pub mod config;
