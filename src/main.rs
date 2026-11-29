#![allow(dead_code)]
use chrono::Local;
use midir::{MidiInput, MidiOutput, MidiOutputConnection};
use phf::phf_map;
use std::error::Error;
use std::process::Command;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU8, Ordering},
    mpsc::{self, RecvTimeoutError, Sender},
};
use std::thread::{self, JoinHandle};
use std::time::Duration;
static MODE: AtomicU8 = AtomicU8::new(0);

// MODE.load(Ordering::Relaxed);
// MODE.store(1, Ordering::Relaxed);

struct Interval {
    stop_tx: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
    callback: Arc<dyn Fn(&mut MidiOutputConnection) + Send + Sync + 'static>,
    connection: Arc<Mutex<MidiOutputConnection>>,
    duration: Duration,
}

impl Interval {
    fn new<F>(callback: F, connection: Arc<Mutex<MidiOutputConnection>>, duration: Duration) -> Self
    where
        F: Fn(&mut MidiOutputConnection) + Send + Sync + 'static,
    {
        Self {
            stop_tx: None,
            handle: None,
            callback: Arc::new(callback),
            connection,
            duration,
        }
    }

    // lout: &mut MidiOutputConnection
    fn start(&mut self) {
        if self.handle.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.stop_tx = Some(tx);

        let callback = Arc::clone(&self.callback);
        let connection = Arc::clone(&self.connection);
        let duration = self.duration;

        self.handle = Some(thread::spawn(move || {
            loop {
                // callback(lout);
                {
                    let mut midi = connection.lock().unwrap();
                    callback(&mut midi);
                }

                match rx.recv_timeout(duration) {
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
        }));
    }

    fn stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let midi_out = MidiOutput::new("Launchpad Rust Output")?;
    let out_port = midi_out
        .ports()
        .into_iter()
        .find(|port| {
            midi_out
                .port_name(port)
                .map(|name| name.contains("Launchpad X") && name.contains("MIDI"))
                .unwrap_or(false)
        })
        .ok_or("Launchpad X output port not found")?;
    // let mut lout = midi_out.connect(&out_port, "launchpad-output")?;

    let loutc = Arc::new(Mutex::new(midi_out.connect(&out_port, "launchpad-output")?));

    // let message: [u8; 13] = [240, 0, 32, 41, 2, 12, 3, 3, 99, 0, 0, 124, 247];
    // lout.send(&message)?;
    {
        let mut lout = loutc.lock().unwrap();

        let message: [u8; 9] = [0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x0E, 0x01, 0xF7];
        lout.send(&message)?;

        set_all_leds(&mut lout, [0, 0].as_slice())?;
    }
    let mut updaters: Vec<Interval> = Vec::new();
    updaters.push(Interval::new(
        clock_update,
        Arc::clone(&loutc),
        Duration::from_secs(10),
    ));

    let midi_in = MidiInput::new("Launchpad Rust Input")?;
    let in_port = midi_in
        .ports()
        .into_iter()
        .find(|port| {
            midi_in
                .port_name(port)
                .map(|name| name.contains("Launchpad X") && name.contains("MIDI"))
                .unwrap_or(false)
        })
        .ok_or("Launchpad X input port not found")?;

    let (tx, rx) = mpsc::channel::<[u8; 2]>();
    let _input_conn = midi_in.connect(
        &in_port,
        "launchpad-input",
        move |_timestamp, message, _| {
            if message.len() < 3 {
                return;
            }
            if message[0] & 0xF0 == 0x90 || message[0] & 0xF0 == 0xB0 {
                let _ = tx.send([message[1], message[2]]);
            }
        },
        (),
    )?;
    for note in rx {
        let mut lout = loutc.lock().unwrap();
        handle_input(&mut lout, note[0], note[1], &mut updaters);
    }

    Ok(())
}

fn set_leds(lout: &mut MidiOutputConnection, spec: &[Vec<u8>]) -> Result<(), String> {
    if spec.len() == 1 && spec[0][0] != 3 {
        return lout
            .send([144, spec[0][0], spec[0][2]].as_slice())
            .map_err(|e| e.to_string());
    }
    if spec.len() > 81 {
        return Err("Max 81 colourspecs at a time".to_string());
    }

    let mut data: Vec<u8> = Vec::new();
    for info in spec {
        if info.len() < 3 {
            return Err("Invalid colourspec".to_string());
        }
        data.extend([info[1], info[0]]);

        if info[1] == 3 {
            if info.len() < 5 {
                return Err("RGB colourspec requires 5 values".to_string());
            }
            data.extend([info[2] / 2, info[3] / 2, info[4] / 2]);
        } else {
            data.push(info[2]);
        }
    }

    let mut message = vec![240, 0, 32, 41, 2, 12, 3];
    message.extend(data);
    message.push(247);
    lout.send(&message).map_err(|e| e.to_string())
}
fn set_all_leds(lout: &mut MidiOutputConnection, spec: &[u8]) -> Result<(), String> {
    let specs: Vec<Vec<u8>> = (0..81)
        .map(|i| {
            let mut cspec = vec![((i / 9) * 10 + 11 + (i % 9)) as u8];
            cspec.extend_from_slice(spec);
            cspec
        })
        .collect();
    set_leds(lout, &specs)
}
fn led_palette(lout: &mut MidiOutputConnection) -> Result<(), String> {
    let data: Vec<Vec<u8>> = (0..64)
        .map(|i| [((8 - i / 8) * 10 + (i % 8) + 1) as u8, 0, i as u8].to_vec())
        .collect();
    set_leds(lout, &data)
}

fn send_text(
    lout: &mut MidiOutputConnection,
    text: &str,
    palette: Option<u8>,
    rgb: Option<[u8; 3]>,
    speed: u8,
    loop_text: bool,
) -> Result<(), String> {
    let mut text_data = Vec::new();
    for c in text.chars() {
        if c.is_ascii() {
            text_data.push(c as u8);
        } else {
            return Err("Invalid non-ascii character.".to_string());
        }
    }

    let mut data = vec![
        240,
        0,
        32,
        41,
        2,
        12,
        7,
        if loop_text { 1 } else { 0 },
        speed,
        if palette.is_some() { 0 } else { 1 },
    ];
    if let Some(palette) = palette {
        data.push(palette);
    } else if let Some(rgb) = rgb {
        data.extend_from_slice(&rgb);
    } else {
        return Err("No palette or RGB provided.".to_string());
    }
    data.extend(text_data);
    data.push(247);

    lout.send(&data).map_err(|e| e.to_string())?;
    Ok(())
}
fn stop_text(lout: &mut MidiOutputConnection) -> Result<(), midir::SendError> {
    lout.send([240, 0, 32, 41, 2, 12, 7, 247].as_slice())
}

fn reset(updaters: &mut Vec<Interval>) {
    for updater in updaters {
        updater.stop();
    }
}

// static LAYOUTS: [[[u8; 8]; 8]; 2] = [[[0; 8]; 8], [[1; 8]; 8]];

fn update(lout: &mut MidiOutputConnection, mode: u8, updaters: &mut [Interval]) {
    MODE.store(mode, Ordering::Relaxed);
    let _ = set_all_leds(lout, [0, 0].as_slice());
    match mode {
        0 => {}
        1 => {
            let mut spec: Vec<Vec<u8>> = Vec::new();
            spec.extend(COMMANDS.entries().map(|(k, (c, _))| vec![*k, 0, *c]));

            spec.extend([
                vec![19, 0, 3],
                vec![29, 0, 5],
                vec![14, 0, 45],
                vec![13, 0, 37],
                vec![24, 0, 5],
            ]);
            let _ = set_leds(lout, &spec);
        }
        2 => {
            let _ = led_palette(lout);
        }
        3 => {
            if let Some(updater) = updaters.get_mut(0) {
                updater.start();
            }
        }
        6 => {
            let mut spec: Vec<Vec<u8>> = Vec::new();
            for r in 0..8 {
                for c in 0..8 {
                    spec.push(vec![
                        (8 - r) * 10 + c + 1,
                        0,
                        KEYBOARD_GROUP_CLR[KEYBOARD_GROUPS[r as usize][c as usize] as usize],
                    ]);
                }
            }
            let _ = set_leds(lout, &spec);
        }
        _ => {}
    }
}

static COMMANDS: phf::Map<u8, (u8, &str)> = phf_map! {
    15u8 => (49u8, "protonvpn-app"),
    16u8 => ( 1u8, "mousepad"),
    17u8 => (49u8, "/usr/bin/github-desktop"),
    18u8 => (41u8, "code"),
    25u8 => (41u8, "/usr/bin/steam"),
    26u8 => (45u8, "/usr/bin/discord"),
    27u8 => (21u8, "spotify-launcher"),
    28u8 => ( 9u8, "/usr/lib/firefox/firefox"),
    35u8 => ( 3u8, "kdeconnect-app"),
    36u8 => (37u8, "Telegram"),
    37u8 => ( 3u8, "openrgb"),
    38u8 => (41u8, "nautilus-autorun-software"),
    45u8 => ( 3u8, "libreoffice"),
    46u8 => (41u8, "libreoffice --writer"),
    47u8 => (25u8, "libreoffice --calc"),
    48u8 => ( 9u8, "libreoffice --impress"),
};

fn handle_input(lout: &mut MidiOutputConnection, note: u8, vel: u8, updaters: &mut Vec<Interval>) {
    // println!("{}, {}", note, vel);

    if vel > 0 {
        if note == 19 || note == 29 || note == 39 {
            reset(updaters);
        }

        if MODE.load(Ordering::Relaxed) == 1 {
            if note == 19 {
                update(lout, 0, updaters)
            } else if note == 29 {
                let _ = Command::new("hyprctl")
                    .args(["dispatch", "hl.dsp.window.close()"])
                    .spawn();
            } else if note / 10 >= 1 && note / 10 <= 4 && note % 10 >= 5 && note % 10 <= 8 {
                let _ = Command::new(COMMANDS.get(&note).unwrap().1).spawn();
            }
        } else {
            if note == 19 {
                update(lout, 1, updaters)
            }
            if note == 29 {
                update(lout, 0, updaters)
            }
        }
        if note == 39 {
            update(lout, 2, updaters)
        }

        match MODE.load(Ordering::Relaxed) {
            1 => match note {
                14 => update(lout, 3, updaters),
                13 => update(lout, 4, updaters),
                24 => update(lout, 6, updaters),
                _ => {}
            },
            2 => {
                if (note % 10) > 8 {
                    return;
                }
                let noteclr: u8 = (8 - (note / 10)) * 8 + note % 10 - 1;
                let mut spec: Vec<Vec<u8>> = Vec::new();
                for i in 0..2 {
                    let index = if i == 0 { noteclr / 10 } else { noteclr % 10 };
                    if i == 0 && index == 0 {
                        continue;
                    }
                    for r in 0..4 {
                        for c in 0..4 {
                            spec.push(vec![
                                (if note / 10 <= 4 { 81 } else { 41 } + (i as u8 % 2) * 4)
                                    - (10 * r)
                                    + c,
                                0,
                                DIGITS_PX[index as usize][r as usize][c as usize] * noteclr,
                            ]);
                        }
                    }
                }
                let _ = set_leds(lout, &spec);
            }
            4 => update(lout, 5, updaters),
            6 => {
                let kr: u8 = 8 - note / 10;
                let kc: u8 = note % 10 - 1;

                if !(0..=7).contains(&kr) || !(0..=7).contains(&kc) {
                    return;
                }

                println!("{}", KEYBOARD_LAYOUT[kr as usize][kc as usize]);
            }
            _ => {}
        }
    } else {
        match MODE.load(Ordering::Relaxed) {
            2 => {
                let _ = led_palette(lout);
            }
            67 => {}
            _ => {}
        }
    }
}

//

static KEYBOARD_LAYOUT: [[&str; 8]; 8] = [
    ["esc", "`", "/", "\\", "home", "end", "del", "toggle"],
    ["tab", ";", "'", "[", "]", "-", "=", "#"],
    ["1", "2", "3", "4", "5", "6", "7", "8"],
    ["q", "w", "e", "r", "u", "i", "o", "9"],
    ["a", "s", "d", "t", "y", "l", "p", "0"],
    ["shift", "z", "f", "g", "h", "j", "k", "enter"],
    ["ctrl", "x", "c", "v", "b", "n", "m", "backspace"],
    ["win", "alt", "space", "space", "space", "space", ",", "."],
];
static KEYBOARD_GROUPS: [[u8; 8]; 8] = [
    [1, 8, 8, 8, 1, 1, 1, 9],
    [1, 8, 8, 8, 8, 8, 8, 8],
    [2, 2, 2, 2, 2, 2, 2, 2],
    [4, 3, 4, 4, 5, 5, 5, 2],
    [3, 3, 3, 4, 4, 6, 5, 2],
    [1, 7, 6, 6, 6, 6, 6, 1],
    [1, 7, 7, 7, 7, 7, 7, 1],
    [1, 1, 9, 9, 9, 9, 8, 8],
];
static KEYBOARD_GROUP_CLR: [u8; 10] = [0, 41, 53, 5, 49, 45, 33, 45, 33, 49];

static DIGITS_PX: [[[u8; 4]; 4]; 10] = [
    [[0, 1, 1, 0], [1, 0, 0, 1], [1, 0, 0, 1], [0, 1, 1, 0]],
    [[0, 0, 1, 0], [1, 1, 1, 0], [0, 0, 1, 0], [1, 1, 1, 1]],
    [[1, 1, 1, 0], [0, 0, 1, 0], [0, 1, 0, 0], [0, 1, 1, 1]],
    [[1, 1, 1, 0], [0, 0, 1, 1], [0, 0, 0, 1], [1, 1, 1, 1]],
    [[1, 0, 0, 1], [1, 0, 0, 1], [1, 1, 1, 1], [0, 0, 0, 1]],
    [[0, 1, 1, 1], [0, 1, 0, 0], [0, 0, 1, 0], [1, 1, 1, 0]],
    [[0, 1, 1, 1], [1, 0, 0, 0], [1, 1, 1, 1], [1, 1, 1, 1]],
    [[1, 1, 1, 1], [0, 0, 0, 1], [0, 0, 1, 0], [0, 1, 0, 0]],
    [[1, 1, 1, 0], [1, 0, 1, 1], [1, 1, 0, 1], [0, 1, 1, 1]],
    [[1, 1, 1, 1], [1, 0, 0, 1], [1, 1, 1, 1], [0, 0, 0, 1]],
];
static DIGITS_CLR: [u8; 10] = [37, 45, 49, 54, 3, 5, 9, 13, 21, 29];

fn clock_update(lout: &mut MidiOutputConnection) {
    let now = Local::now();
    let time = now.format("%H%M").to_string();

    let mut spec: Vec<Vec<u8>> = Vec::new();
    for (i, ch) in time.chars().enumerate() {
        let index = ch.to_digit(10).unwrap() as usize;
        for r in 0..4 {
            for c in 0..4 {
                spec.push(vec![
                    (81 - ((i as u8 / 2) * 40) + (i as u8 % 2) * 4) - (10 * r) + c,
                    0,
                    DIGITS_PX[index][r as usize][c as usize] * DIGITS_CLR[index],
                ]);
            }
        }
    }

    let _ = set_leds(lout, &spec);
}
