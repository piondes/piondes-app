//! Couche audio PipeWire : volume par source et global, sinks virtuels,
//! routage multiroom (monitor du sink « multiroom » poussé vers snapserver).
//!
//! Pilotage via `pw-cli`/`pactl` en premier temps ; une liaison libpipewire
//! est envisageable plus tard si le pilotage par CLI devient limitant.
