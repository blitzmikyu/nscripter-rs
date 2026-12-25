//! The frame-pump session: the engine boundary shape matching the
//! leaflegacy-present contract pattern.
//!
//! Contract:
//! - Host pumps virtual frames: `pump_frame(input)` advances the engine by
//!   one frame quantum (1000/60 ms of virtual time).
//! - Engine composites into an internal RGBA framebuffer; the host copies
//!   it out with `framebuffer()`.
//! - Audio is a drained command FIFO: music/SE/voice semantics are
//!   engine-side, decode/output host-side. `drain_audio()` yields rows.
//! - Input arrives as host-neutral events. The engine remains the modal
//!   authority.
//!
//! The ownership pattern with the VisualCore is documented in
//! `visual_core.rs`: the core moves into the machine for script execution
//! and back out for compositing — Box swaps, once per pump at most.

use nscripter_core::Result;
use nscripter_vm::exec::{Machine, Suspend};
use nscripter_vm::script_model::ScriptBuffer;
use nscripter_vm::visual_sink::NullSink;
use std::collections::VecDeque;
use std::path::Path;

use crate::compositor::Framebuffer;
use crate::effects::EffectState;
use crate::visual_core::VisualCore;

/// Virtual frame quantum: 1/60 second per pumped frame.
pub const FRAME_MS: u64 = 1000 / 60;

/// Host-neutral input events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    /// Advance click (left click / enter / gamepad confirm).
    Advance,
    /// Cancel/menu (right click).
    Cancel,
    /// A numbered button was activated.
    Button(i32),
    /// Select-menu choice, 1-based.
    SelectChoice(usize),
    /// Skip-mode level (ctrl held).
    Skip(bool),
}

/// Audio command rows out of the FIFO — host executes against wall clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioCommand {
    PlaySe { channel: i32, file: String },
    StopSe { channel: i32 },
    PlayMusic { file: String, looping: bool },
    StopMusic,
    MusicFadeOut { duration_ms: i32 },
    MusicVolume { volume: i32 },
    SeVolume { volume: i32 },
    VoiceVolume { volume: i32 },
}

/// What pump_frame reports back.
#[derive(Debug, Clone, Default)]
pub struct PumpEvents {
    pub frame_dirty: bool,
    pub terminal: bool,
    pub waiting_input: bool,
    pub select_presented: bool,
}

pub struct NsSession<'a> {
    machine: Machine<'a>,
    core: Option<VisualCore>,
    fb: Framebuffer,
    scratch: Framebuffer,
    effect: Option<EffectState>,
    suspended: Option<Suspend>,
    now_ms: u64,
    audio_fifo: VecDeque<AudioCommand>,
    frames: u64,
    pub select_options: Vec<Vec<u8>>,
    dirty: bool,
}

impl<'a> NsSession<'a> {
    /// Open a session over a decoded script buffer and game directory.
    pub fn open(
        script: &'a ScriptBuffer,
        game_dir: &Path,
        font_bytes: Option<&[u8]>,
    ) -> Result<NsSession<'a>> {
        let machine = Machine::new(script);
        let core = VisualCore::open(game_dir, font_bytes)?;
        Ok(NsSession {
            machine,
            core: Some(core),
            fb: Framebuffer::new(800, 600),
            scratch: Framebuffer::new(800, 600),
            effect: None,
            suspended: None,
            now_ms: 0,
            audio_fifo: VecDeque::new(),
            frames: 0,
            select_options: Vec::new(),
            dirty: true,
        })
    }

    pub fn framebuffer(&self) -> &Framebuffer {
        &self.fb
    }

    pub fn drain_audio(&mut self) -> Vec<AudioCommand> {
        self.audio_fifo.drain(..).collect()
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    /// Access the machine transcript (evidence surface — unchanged).
    pub fn transcript_rows(&self) -> &[String] {
        &self.machine.transcript.rows
    }

    /// Access the machine for harness-level operations (deterministic
    /// input policy drives through the same public API the transcript
    /// harness uses).
    pub fn machine(&mut self) -> &mut Machine<'a> {
        &mut self.machine
    }

    /// Boot: run the machine until its first suspension.
    pub fn boot(&mut self) -> Result<()> {
        self.run_machine()?;
        self.composite_now();
        Ok(())
    }

    /// Pump one frame.
    pub fn pump_frame(&mut self, input: Option<InputEvent>) -> Result<PumpEvents> {
        self.frames += 1;
        self.now_ms += FRAME_MS;
        let mut events = PumpEvents::default();

        // 1. advance effect clock
        if let Some(fx) = &mut self.effect {
            fx.advance(FRAME_MS);
            if fx.finished() {
                // land on the final frame exactly
                self.fb.rgba.copy_from_slice(&fx.dst.rgba);
                self.effect = None;
            }
            self.dirty = true;
        }

        // 2. input resolution against modal state
        if let Some(inp) = input {
            self.handle_input(inp)?;
        }

        // 3. resume timed waits
        let resume = matches!(&self.suspended, Some(Suspend::Wait { until_ms }) if self.now_ms >= *until_ms);
        if resume {
            self.suspended = None;
            self.run_machine()?;
        }

        // 4. composite
        self.composite_now();

        events.frame_dirty = self.dirty;
        self.dirty = false;
        events.terminal = matches!(self.suspended, Some(Suspend::End));
        events.waiting_input = matches!(
            self.suspended,
            Some(Suspend::Clickwait) | Some(Suspend::Newpage) | Some(Suspend::ButtonWait)
        );
        events.select_presented = matches!(self.suspended, Some(Suspend::Select));
        Ok(events)
    }

    fn handle_input(&mut self, inp: InputEvent) -> Result<()> {
        match inp {
            InputEvent::Advance => match self.suspended {
                Some(Suspend::Clickwait) | Some(Suspend::Newpage) => {
                    self.suspended = None;
                    self.run_machine()?;
                }
                Some(Suspend::ButtonWait) => {
                    self.machine.button_click(0)?;
                    self.suspended = None;
                    self.run_machine()?;
                }
                _ => {}
            },
            InputEvent::Button(no) => {
                if matches!(self.suspended, Some(Suspend::ButtonWait)) {
                    self.machine.button_click(no)?;
                    self.suspended = None;
                    self.run_machine()?;
                }
            }
            InputEvent::SelectChoice(n) => {
                if matches!(self.suspended, Some(Suspend::Select)) {
                    self.machine.select_choose(n)?;
                    self.select_options.clear();
                    self.suspended = None;
                    self.run_machine()?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Run the machine with the visual core installed as its sink, then
    /// reclaim the core.
    fn run_machine(&mut self) -> Result<()> {
        // install the core
        if let Some(core) = self.core.take() {
            self.machine.visual = Box::new(core);
        }
        let outcome = self.machine.run(Some(self.machine.steps + 200_000));
        // reclaim
        let boxed = std::mem::replace(&mut self.machine.visual, Box::new(NullSink));
        let any = boxed.into_any();
        if let Ok(core) = any.downcast::<VisualCore>() {
            self.core = Some(*core);
        }
        let outcome = outcome?;
        if matches!(outcome, Suspend::Select) {
            self.select_options = self
                .machine
                .pending_select
                .iter()
                .map(|o| o.text.clone())
                .collect();
        }
        self.suspended = Some(outcome);
        Ok(())
    }

    /// Composite: drain print requests into effect state, render frame.
    fn composite_now(&mut self) {
        let Some(core) = self.core.as_mut() else { return };
        // drain print requests — the machine's effect table resolves
        // custom effect numbers
        let requests: Vec<(i32, Option<i32>)> = core
            .print_requests
            .drain(..)
            .map(|r| (r.effect, r.duration))
            .collect();
        for (effect_no, duration) in requests {
            let (etype, tdur) = self
                .machine
                .effects
                .get(&effect_no)
                .map(|d| (d.effect_type, d.duration_ms))
                .unwrap_or((effect_no, 0));
            // freeze current fb as the effect source BEFORE re-compositing
            let fx = {
                let current_fb = Framebuffer {
                    width: self.fb.width,
                    height: self.fb.height,
                    rgba: self.fb.rgba.clone(),
                };
                core.begin_effect(effect_no, duration, etype, tdur, &current_fb, self.now_ms)
            };
            if let Some(fx) = fx {
                self.effect = Some(fx);
            }
            self.dirty = true;
        }
        // drain audio
        for cmd in core.audio_pending.drain(..) {
            self.audio_fifo.push_back(cmd);
        }
        // render: effect interpolation or direct composite
        if let Some(fx) = &self.effect {
            fx.render(&mut self.fb);
        } else {
            core.composite_plain(&mut self.scratch, self.now_ms);
            std::mem::swap(&mut self.fb, &mut self.scratch);
        }
    }
}
