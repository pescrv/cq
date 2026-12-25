//! End-to-end integration tests for `cq-engine` against loopback mock `PlutoIiodClient`
//! and `SpyServerSource` TCP servers, plus `WatchMachine` + `InstantReplayBuffer` -> decoder
//! and `TxPipeline` / `TxSafetyInterlock` smoke tests. Zero physical hardware required.

use std::collections::HashMap;
use std::f32::consts::TAU as TAU_F32;
use std::f64::consts::TAU;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use cq_decoders::DecoderRegistry;
use cq_dsp::IqBlock;
use cq_engine::{
    ArbiterError, AudioFormat, AudioRecorder, ChannelizerError, DeviceArbiter, InstantReplayBuffer,
    InstantReplayConfig, JsonlEventLog, MemoryEventLog, MultiVfoChannelizer, PassWindow,
    TxPipeline, TxPipelineError, TxPipelineState, VfoDemodKind, WatchConfig, WatchEvent,
    WatchEventKind, WatchMachine, WatchState,
};
use cq_hw::{
    complex_to_cu8, HwError, PlutoGainMode, PlutoIiodClient, SdrBackend, SigMfDataType,
    SigMfSource, SpyServerClientSync, SpyServerDeviceInfo, SpyServerDeviceType,
    SpyServerMessageHeader, SpyServerSource, CMD_HELLO, CMD_SET_SETTING, MSG_TYPE_CLIENT_SYNC,
    MSG_TYPE_DEVICE_INFO, MSG_TYPE_INT16_IQ, MSG_TYPE_UINT8_IQ, PLUTO_FIR_DECIM2, PLUTO_PHY_DEVICE,
    PLUTO_RX_DEVICE, SETTING_GAIN, SETTING_IQ_DECIMATION, SETTING_IQ_FORMAT, SETTING_IQ_FREQUENCY,
    SETTING_STREAMING_ENABLED, SETTING_STREAMING_MODE, SPYSERVER_CMD_HEADER_LEN,
    SPYSERVER_PROTOCOL_VERSION, STREAM_FORMAT_INT16, STREAM_FORMAT_INVALID, STREAM_MODE_IQ_ONLY,
};
use cq_protocol::{DeviceInfo, DeviceRole, ItuRegion, LeasePriority};
use num_complex::Complex32;

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// RAII cleanup helper for temporary files created during integration tests.
struct TempPaths {
    paths: Vec<PathBuf>,
}

impl TempPaths {
    fn new() -> Self {
        Self { paths: Vec::new() }
    }

    fn alloc(&mut self, prefix: &str, ext: &str) -> PathBuf {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = if ext.is_empty() {
            format!("cq-engine-it-{prefix}-{}-{id}", std::process::id())
        } else {
            format!("cq-engine-it-{prefix}-{}-{id}.{ext}", std::process::id())
        };
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_file(&path);
        self.paths.push(path.clone());
        path
    }

    fn track(&mut self, path: PathBuf) {
        self.paths.push(path);
    }
}

impl Drop for TempPaths {
    fn drop(&mut self) {
        for p in &self.paths {
            let _ = fs::remove_file(p);
        }
    }
}

struct MockIiodSummary {
    still_open: bool,
    closed: bool,
    fir_written: bool,
    blocks_served: usize,
}

fn encode_ad9361_nfm_plus_tone_block(
    sample_offset: usize,
    num_samples: usize,
    sample_rate_hz: u32,
    carrier_offset_hz: f32,
    audio_mod_hz: f32,
) -> Vec<u8> {
    let mut raw = Vec::with_capacity(num_samples * 4);
    let sr = sample_rate_hz as f32;
    let max_dev_hz = 2_500.0_f32;
    let mod_index = max_dev_hz / audio_mod_hz;
    for i in 0..num_samples {
        let n = (sample_offset + i) as f32;
        let fm_phase = mod_index * (TAU_F32 * audio_mod_hz * n / sr).sin();
        let phase = TAU_F32 * carrier_offset_hz * n / sr + fm_phase;
        let re = (phase.cos() * 1024.0).round() as i16;
        let im = (phase.sin() * 1024.0).round() as i16;
        raw.extend_from_slice(&re.to_le_bytes());
        raw.extend_from_slice(&im.to_le_bytes());
    }
    raw
}

fn write_iiod_attr_reply(sock: &mut TcpStream, value: Option<&String>) {
    if let Some(val) = value {
        let payload = format!("{val}\n");
        let resp = format!("{}\n{payload}", payload.len());
        sock.write_all(resp.as_bytes()).expect("iiod read reply");
    } else {
        sock.write_all(b"-2\n").expect("iiod enoent");
    }
}

fn read_iiod_write_payload(reader: &mut BufReader<TcpStream>, len_s: &str) -> String {
    let len: usize = len_s.parse().expect("iiod write len");
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).expect("iiod write body");
    reader
        .get_mut()
        .write_all(format!("{len}\n").as_bytes())
        .expect("iiod write ack");
    String::from_utf8_lossy(&buf).to_string()
}

fn default_mock_iiod_attrs() -> HashMap<String, String> {
    HashMap::from([
        (
            "ad9361-phy:output:altvoltage0:frequency".to_string(),
            "2400000000".to_string(),
        ),
        (
            "ad9361-phy:input:voltage0:sampling_frequency".to_string(),
            "1024000".to_string(),
        ),
        (
            "ad9361-phy:input:voltage0:rf_bandwidth".to_string(),
            "1000000".to_string(),
        ),
        (
            "ad9361-phy:input:voltage0:gain_control_mode".to_string(),
            "slow_attack".to_string(),
        ),
        (
            "ad9361-phy:input:voltage0:hardwaregain".to_string(),
            "28.0 dB".to_string(),
        ),
    ])
}

fn spawn_mock_iiod_server(
    listener: TcpListener,
    carrier_offset_hz: f32,
) -> thread::JoinHandle<MockIiodSummary> {
    thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept iiod");
        let mut reader = BufReader::new(stream);
        let mut attrs = default_mock_iiod_attrs();
        let mut opened = false;
        let mut closed = false;
        let mut fir_written = false;
        let mut sample_cursor = 0usize;
        let mut blocks_served = 0usize;

        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).expect("iiod read line") == 0 {
                break;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            match parts.as_slice() {
                ["HELP"] => {
                    reader
                        .get_mut()
                        .write_all(b"HELP READ WRITE OPEN CLOSE READBUF EXIT\n")
                        .expect("iiod help");
                }
                ["READ", dev, attr] => {
                    write_iiod_attr_reply(reader.get_mut(), attrs.get(&format!("{dev}:{attr}")));
                }
                ["READ", dev, dir, chan, attr] => {
                    let key = format!("{dev}:{dir}:{chan}:{attr}");
                    write_iiod_attr_reply(reader.get_mut(), attrs.get(&key));
                }
                ["WRITE", dev, attr, len_s] => {
                    let val = read_iiod_write_payload(&mut reader, len_s);
                    if *dev == PLUTO_PHY_DEVICE && *attr == "filter_fir_config" {
                        fir_written = val.contains("DEC 2");
                    }
                    attrs.insert(format!("{dev}:{attr}"), val);
                }
                ["WRITE", dev, dir, chan, attr, len_s] => {
                    let val = read_iiod_write_payload(&mut reader, len_s);
                    attrs.insert(format!("{dev}:{dir}:{chan}:{attr}"), val);
                }
                ["OPEN", dev, _samples, _mask] if *dev == PLUTO_RX_DEVICE => {
                    opened = true;
                    reader.get_mut().write_all(b"0\n").expect("iiod open ack");
                }
                ["READBUF", dev, bytes_s] if *dev == PLUTO_RX_DEVICE && opened => {
                    let requested: usize = bytes_s.parse().expect("readbuf bytes");
                    let n_samples = requested / 4;
                    let sr: u32 = attrs
                        .get("ad9361-phy:input:voltage0:sampling_frequency")
                        .expect("sr attr")
                        .parse()
                        .expect("sr parse");
                    let raw = encode_ad9361_nfm_plus_tone_block(
                        sample_cursor,
                        n_samples,
                        sr,
                        carrier_offset_hz,
                        1_000.0,
                    );
                    sample_cursor += n_samples;
                    blocks_served += 1;
                    reader
                        .get_mut()
                        .write_all(format!("{}\n00000003\n", raw.len()).as_bytes())
                        .expect("readbuf hdr");
                    reader.get_mut().write_all(&raw).expect("readbuf data");
                }
                ["CLOSE", dev] if *dev == PLUTO_RX_DEVICE => {
                    closed = true;
                    opened = false;
                    reader.get_mut().write_all(b"0\n").expect("iiod close ack");
                }
                ["EXIT"] => break,
                other => panic!("unexpected iiod command: {other:?}"),
            }
        }

        MockIiodSummary {
            still_open: opened,
            closed,
            fir_written,
            blocks_served,
        }
    })
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn read_spyserver_cmd(sock: &mut TcpStream) -> (u32, Vec<u8>) {
    let mut hdr = [0u8; SPYSERVER_CMD_HEADER_LEN];
    sock.read_exact(&mut hdr).expect("spyserver cmd hdr");
    let cmd_type = read_u32_le(&hdr, 0);
    let body_size = read_u32_le(&hdr, 4) as usize;
    let mut body = vec![0u8; body_size];
    if body_size > 0 {
        sock.read_exact(&mut body).expect("spyserver cmd body");
    }
    (cmd_type, body)
}

fn write_spyserver_frame(
    sock: &mut TcpStream,
    message_type: u32,
    stream_type: u32,
    sequence_number: u32,
    body: &[u8],
) {
    sock.write_all(
        &SpyServerMessageHeader {
            protocol_id: SPYSERVER_PROTOCOL_VERSION,
            message_type,
            stream_type,
            sequence_number,
            body_size: body.len() as u32,
        }
        .encode(),
    )
    .expect("spyserver frame hdr");
    sock.write_all(body).expect("spyserver frame body");
}

fn encode_spyserver_tone_i16(
    num_samples: usize,
    sample_rate_hz: u32,
    offset_hz: f32,
    amp: f32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(num_samples * 4);
    let sr = sample_rate_hz as f32;
    for i in 0..num_samples {
        let phase = TAU_F32 * offset_hz * (i as f32) / sr;
        let re = (phase.cos() * amp * 32_767.0).round() as i16;
        let im = (phase.sin() * amp * 32_767.0).round() as i16;
        out.extend_from_slice(&re.to_le_bytes());
        out.extend_from_slice(&im.to_le_bytes());
    }
    out
}

fn encode_spyserver_tone_u8(
    num_samples: usize,
    sample_rate_hz: u32,
    offset_hz: f32,
    amp: f32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(num_samples * 2);
    let sr = sample_rate_hz as f32;
    for i in 0..num_samples {
        let phase = TAU_F32 * offset_hz * (i as f32) / sr;
        let bytes = complex_to_cu8(Complex32::new(phase.cos() * amp, phase.sin() * amp));
        out.extend_from_slice(&bytes);
    }
    out
}

fn spawn_mock_spyserver(
    listener: TcpListener,
    block_samples: usize,
    stream_rate_hz: u32,
) -> thread::JoinHandle<Vec<(u32, u32)>> {
    thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept spyserver");
        let (cmd, body) = read_spyserver_cmd(&mut sock);
        assert_eq!(cmd, CMD_HELLO);
        assert_eq!(read_u32_le(&body, 0), SPYSERVER_PROTOCOL_VERSION);

        let sync = SpyServerClientSync {
            can_control: true,
            gain: 10,
            device_center_frequency: 145_700_000,
            iq_center_frequency: 145_700_000,
            fft_center_frequency: 145_700_000,
            minimum_iq_center_frequency: 130_000_000,
            maximum_iq_center_frequency: 160_000_000,
            minimum_fft_center_frequency: 130_000_000,
            maximum_fft_center_frequency: 160_000_000,
        };
        write_spyserver_frame(&mut sock, MSG_TYPE_CLIENT_SYNC, 0, 0, &sync.encode());

        let dev = SpyServerDeviceInfo {
            device_type: SpyServerDeviceType::AirspyOne,
            device_serial: 0x00C0_FFEE,
            maximum_sample_rate: 8_192_000,
            maximum_bandwidth: 6_000_000,
            decimation_stage_count: 5,
            gain_stage_count: 1,
            maximum_gain_index: 21,
            minimum_frequency: 24_000_000,
            maximum_frequency: 1_800_000_000,
            resolution: 12,
            minimum_iq_decimation: 2,
            forced_iq_format: STREAM_FORMAT_INVALID,
        };
        write_spyserver_frame(&mut sock, MSG_TYPE_DEVICE_INFO, 0, 1, &dev.encode());

        // Expect: mode, iq_format, tune, sample_rate (decimation), gain, streaming_enabled
        let mut settings = Vec::new();
        for _ in 0..6 {
            let (cmd_type, cmd_body) = read_spyserver_cmd(&mut sock);
            assert_eq!(cmd_type, CMD_SET_SETTING);
            settings.push((read_u32_le(&cmd_body, 0), read_u32_le(&cmd_body, 4)));
        }

        // Frame seq 10: Int16 IQ tone at +100 kHz.
        let i16_body = encode_spyserver_tone_i16(block_samples, stream_rate_hz, 100_000.0, 0.5);
        write_spyserver_frame(
            &mut sock,
            MSG_TYPE_INT16_IQ,
            STREAM_MODE_IQ_ONLY,
            10,
            &i16_body,
        );
        // Frame seq 14 (intentional gap): Uint8 IQ tone at -200 kHz.
        let u8_body = encode_spyserver_tone_u8(block_samples, stream_rate_hz, -200_000.0, 0.6);
        write_spyserver_frame(
            &mut sock,
            MSG_TYPE_UINT8_IQ,
            STREAM_MODE_IQ_ONLY,
            14,
            &u8_body,
        );

        settings
    })
}

fn morse_symbols(ch: char) -> &'static str {
    match ch.to_ascii_uppercase() {
        'A' => ".-",
        'B' => "-...",
        'C' => "-.-.",
        'D' => "-..",
        'E' => ".",
        'Q' => "--.-",
        'R' => ".-.",
        'U' => "..-",
        'X' => "-..-",
        'Y' => "-.--",
        'Z' => "--..",
        '4' => "....-",
        '5' => ".....",
        _ => "",
    }
}

fn synthesize_cw_audio(sample_rate_hz: u32, tone_hz: f64, wpm: f64, text: &str) -> Vec<f32> {
    let dot_secs = 1.2 / wpm;
    let dot_samples = (dot_secs * f64::from(sample_rate_hz)).round() as usize;
    let sr = f64::from(sample_rate_hz);
    let mut out = vec![0.0_f32; (0.5 * sr).round() as usize];
    let mut phase = 0.0_f64;

    let push_key = |buf: &mut Vec<f32>, phase: &mut f64, samples: usize, key_down: bool| {
        let ramp = (dot_samples / 8).clamp(4, 48);
        for i in 0..samples {
            let env = if key_down {
                if i < ramp {
                    i as f64 / ramp as f64
                } else if i + ramp >= samples {
                    (samples - i) as f64 / ramp as f64
                } else {
                    1.0
                }
            } else {
                0.0
            };
            buf.push((env * 0.65 * phase.sin()) as f32);
            *phase += TAU * tone_hz / sr;
        }
    };

    for word in text.split(' ') {
        for ch in word.chars() {
            let syms = morse_symbols(ch);
            for (idx, sym) in syms.chars().enumerate() {
                let len = if sym == '-' {
                    dot_samples * 3
                } else {
                    dot_samples
                };
                push_key(&mut out, &mut phase, len, true);
                if idx + 1 < syms.len() {
                    push_key(&mut out, &mut phase, dot_samples, false);
                }
            }
            push_key(&mut out, &mut phase, dot_samples * 3, false);
        }
        push_key(&mut out, &mut phase, dot_samples * 4, false);
    }
    // Trailing silence >= 1.2 s so CwDecoder auto-flushes via StreamingDecoder::push_audio_or_iq.
    out.resize(out.len() + (1.5 * sr).round() as usize, 0.0);
    out
}

fn assert_wav_pcm16_valid(wav_bytes: &[u8], expected_rate_hz: u32, expected_frames: u64) {
    assert_eq!(&wav_bytes[0..4], b"RIFF");
    assert_eq!(&wav_bytes[8..12], b"WAVE");
    assert_eq!(u16::from_le_bytes([wav_bytes[20], wav_bytes[21]]), 1); // PCM
    assert_eq!(
        u32::from_le_bytes([wav_bytes[24], wav_bytes[25], wav_bytes[26], wav_bytes[27]]),
        expected_rate_hz
    );
    let data_bytes =
        u32::from_le_bytes([wav_bytes[40], wav_bytes[41], wav_bytes[42], wav_bytes[43]]);
    assert_eq!(u64::from(data_bytes), expected_frames * 2);
    assert_eq!(wav_bytes.len(), 44 + data_bytes as usize);
}

fn configure_mock_pluto(pluto: &mut PlutoIiodClient, center_freq_hz: u64, sample_rate_hz: u32) {
    pluto.tune(center_freq_hz).expect("tune pluto");
    pluto.set_sample_rate(sample_rate_hz).expect("set sr");
    pluto.set_rf_bandwidth(900_000).expect("set rf bw");
    pluto.set_gain(Some(35.0)).expect("set gain");
    assert_eq!(
        pluto.get_gain_control_mode().expect("gain mode"),
        PlutoGainMode::Manual
    );
    pluto.apply_fir_profile(&PLUTO_FIR_DECIM2).expect("fir");
    pluto.set_fir_enabled(true).expect("fir en");
}

fn attach_pluto_test_vfos(
    arbiter: &mut DeviceArbiter,
    chan: &mut MultiVfoChannelizer,
    dev_id: &str,
    center_freq_hz: u64,
) -> (u64, u64, u64) {
    let s_on = chan
        .attach_via_arbiter(
            arbiter,
            dev_id,
            "nfm-on-carrier-iq",
            center_freq_hz + 100_000,
            12_500,
            VfoDemodKind::RawIq,
            64_000,
        )
        .expect("attach s_on");
    let s_off = chan
        .attach_via_arbiter(
            arbiter,
            dev_id,
            "quiet-channel-iq",
            center_freq_hz - 150_000,
            12_500,
            VfoDemodKind::RawIq,
            64_000,
        )
        .expect("attach s_off");
    let s_nfm = chan
        .attach_via_arbiter(
            arbiter,
            dev_id,
            "nfm-recorder",
            center_freq_hz + 100_000,
            12_500,
            VfoDemodKind::Nfm,
            64_000,
        )
        .expect("attach s_nfm");
    assert_eq!(arbiter.slices(dev_id).len(), 3);

    let outside = chan.attach_via_arbiter(
        arbiter,
        dev_id,
        "adsb-out",
        1_090_000_000,
        2_000_000,
        VfoDemodKind::RawIq,
        2_000_000,
    );
    assert!(matches!(
        outside,
        Err(ChannelizerError::Arbiter(
            ArbiterError::OutsideUsablePassband { .. }
        ))
    ));
    assert_eq!(arbiter.slices(dev_id).len(), 3);
    (s_on.slice_id, s_off.slice_id, s_nfm.slice_id)
}

#[test]
fn pluto_iiod_multi_vfo_arbiter_and_wav_recorder_pipeline() {
    let mut temps = TempPaths::new();
    let wav_path = temps.alloc("pluto-nfm", "wav");
    let center_freq_hz = 145_700_000_u64;
    let sample_rate_hz = 1_024_000_u32;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind iiod mock");
    let addr = listener.local_addr().expect("iiod addr");
    let server = spawn_mock_iiod_server(listener, 100_000.0);

    let mut pluto = PlutoIiodClient::connect(addr).expect("connect pluto iiod");
    let dev_id = pluto.info().id.clone();
    configure_mock_pluto(&mut pluto, center_freq_hz, sample_rate_hz);

    let mut arbiter = DeviceArbiter::new();
    arbiter.register_device(pluto.info().clone());
    let (ui_lease, prev) = arbiter
        .acquire_lease(
            &dev_id,
            "studio-ui",
            LeasePriority::Ui,
            center_freq_hz,
            sample_rate_hz,
        )
        .expect("acquire ui lease");
    assert!(prev.is_none());
    assert_eq!(
        arbiter.acquire_lease(
            &dev_id,
            "mcp-client",
            LeasePriority::Mcp,
            144_800_000,
            sample_rate_hz,
        ),
        Err(ArbiterError::LeaseDenied {
            device_id: dev_id.clone(),
            held_by: "studio-ui".to_string(),
            held_priority: LeasePriority::Ui,
        })
    );

    let mut chan =
        MultiVfoChannelizer::new(center_freq_hz, sample_rate_hz, 4096).expect("channelizer");
    let (id_on, id_off, id_nfm) =
        attach_pluto_test_vfos(&mut arbiter, &mut chan, &dev_id, center_freq_hz);
    let nfm_rate = chan.channel_rate_hz(id_nfm).expect("nfm rate");
    let mut recorder = AudioRecorder::create_wav(&wav_path, nfm_rate, 1, AudioFormat::WavPcm16)
        .expect("create wav recorder");

    let mut total_audio_samples = 0usize;
    let mut last_on_power = f32::NEG_INFINITY;
    let mut last_off_power = f32::NEG_INFINITY;
    for _ in 0..4 {
        let block = pluto.read_block(4096).expect("read pluto block");
        assert_eq!(block.center_freq_hz, center_freq_hz);
        assert_eq!(block.sample_rate_hz, sample_rate_hz);
        assert!(!block.discontinuity);

        let outputs = chan.process_block(&block);
        assert_eq!(outputs.len(), 3);
        let out_on = outputs.iter().find(|o| o.slice_id == id_on).expect("on");
        let out_off = outputs.iter().find(|o| o.slice_id == id_off).expect("off");
        let out_nfm = outputs.iter().find(|o| o.slice_id == id_nfm).expect("nfm");
        last_on_power = out_on.power_dbfs;
        last_off_power = out_off.power_dbfs;
        assert!(out_nfm.squelch_open);
        assert_ne!(out_nfm.audio, [] as [f32; 0]);

        recorder
            .write_samples(&out_nfm.audio)
            .expect("write nfm audio");
        total_audio_samples += out_nfm.audio.len();
    }

    assert!(
        last_on_power > last_off_power + 20.0,
        "expected on-channel tone ({last_on_power} dBFS) >> off-channel ({last_off_power} dBFS)"
    );
    let frames_written = recorder.finalize().expect("finalize wav");
    assert_eq!(frames_written, total_audio_samples as u64);
    assert!(frames_written > 0);
    assert_wav_pcm16_valid(
        &fs::read(&wav_path).expect("read wav"),
        nfm_rate,
        frames_written,
    );

    let (sat_lease, preempted) = arbiter
        .acquire_lease(
            &dev_id,
            "sat-pass",
            LeasePriority::SatPass,
            137_900_000,
            sample_rate_hz,
        )
        .expect("sat preempts ui");
    assert_eq!(preempted, Some(ui_lease));
    assert_eq!(arbiter.slices(&dev_id), []);
    assert!(arbiter.release_lease(&dev_id, sat_lease.lease_id));
    assert!(arbiter.active_lease(&dev_id).is_none());

    pluto.close_rx_buffer().expect("close rx buffer");
    drop(pluto);
    let summary = server.join().expect("mock iiod join");
    assert!(!summary.still_open);
    assert!(summary.closed);
    assert!(summary.fir_written);
    assert_eq!(summary.blocks_served, 4);
}

fn exercise_watch_preemption_cycle(
    watch: &mut WatchMachine,
    arbiter: &mut DeviceArbiter,
    chan: &mut MultiVfoChannelizer,
    dev_id: &str,
    warned: &Arc<Mutex<Vec<(u32, f64)>>>,
) {
    let warn_evs = watch.tick(arbiter, 975.0).expect("tick pre-warn");
    assert_eq!(warn_evs.len(), 1);
    assert!(matches!(
        warn_evs[0].event,
        WatchEventKind::SatPreWarn {
            norad_id: 59051,
            ..
        }
    ));
    assert!(matches!(watch.state(), WatchState::SatPreWarn { .. }));
    assert_eq!(warned.lock().expect("warn lock").len(), 1);
    assert_eq!(
        watch.tick(arbiter, 985.0).expect("tick dedup"),
        [] as [WatchEvent; 0]
    );

    let aos_evs = watch.tick(arbiter, 1_000.0).expect("tick aos");
    assert_eq!(aos_evs.len(), 1);
    assert!(matches!(
        aos_evs[0].event,
        WatchEventKind::SatPassPreempted {
            norad_id: 59051,
            preempted_owner: Some(ref owner),
            ..
        } if owner == "watch-idle"
    ));
    assert_eq!(
        arbiter.active_lease(dev_id).expect("sat lease").priority,
        LeasePriority::SatPass
    );
    assert_eq!(arbiter.slices(dev_id), []);

    // Retuning channelizer to the 137.9 MHz satellite downlink evicts all 2m slices.
    let evicted = chan.retune_lo(137_900_000);
    assert_eq!(evicted.len(), 3);
    assert_eq!(chan.channel_count(), 0);

    let los_evs = watch.tick(arbiter, 1_600.0).expect("tick los");
    assert_eq!(los_evs.len(), 1);
    assert!(matches!(
        los_evs[0].event,
        WatchEventKind::SatPassCompleted {
            norad_id: 59051,
            restored_center_freq_hz: 145_700_000,
            ..
        }
    ));
    assert_eq!(
        arbiter
            .active_lease(dev_id)
            .expect("restored lease")
            .priority,
        LeasePriority::IdleScan
    );

    watch.stop(arbiter, 1_605.0).expect("watch stop");
    assert!(arbiter.active_lease(dev_id).is_none());
}

fn attach_spyserver_test_vfos(
    arbiter: &mut DeviceArbiter,
    chan: &mut MultiVfoChannelizer,
    dev_id: &str,
    center_freq_hz: u64,
) -> (u64, u64, u64) {
    let s_pos = chan
        .attach_via_arbiter(
            arbiter,
            dev_id,
            "vfo-pos-100k",
            center_freq_hz + 100_000,
            12_500,
            VfoDemodKind::RawIq,
            64_000,
        )
        .expect("attach s_pos");
    let s_neg = chan
        .attach_via_arbiter(
            arbiter,
            dev_id,
            "vfo-neg-200k",
            center_freq_hz - 200_000,
            12_500,
            VfoDemodKind::RawIq,
            64_000,
        )
        .expect("attach s_neg");
    let s_am = chan
        .attach_via_arbiter(
            arbiter,
            dev_id,
            "vfo-am-audio",
            center_freq_hz - 200_000,
            12_500,
            VfoDemodKind::Am,
            64_000,
        )
        .expect("attach s_am");
    (s_pos.slice_id, s_neg.slice_id, s_am.slice_id)
}

fn verify_spyserver_blocks_and_record_f32(
    spy: &mut SpyServerSource,
    chan: &mut MultiVfoChannelizer,
    ids: (u64, u64, u64),
    block_samples: usize,
    wav_path: &std::path::Path,
) {
    let (id_pos, id_neg, id_am) = ids;
    let mut rec = AudioRecorder::create_wav(
        wav_path,
        chan.channel_rate_hz(id_am).expect("am rate"),
        1,
        AudioFormat::WavF32,
    )
    .expect("wav f32");

    // Block 0: Int16 IQ tone at +100 kHz, continuous.
    let b0 = spy.read_block(block_samples).expect("spy b0");
    assert!(!b0.discontinuity);
    let out0 = chan.process_block(&b0);
    let p0_pos = out0
        .iter()
        .find(|o| o.slice_id == id_pos)
        .expect("pos")
        .power_dbfs;
    let p0_neg = out0
        .iter()
        .find(|o| o.slice_id == id_neg)
        .expect("neg")
        .power_dbfs;
    assert!(p0_pos > p0_neg + 20.0, "block 0: {p0_pos} vs {p0_neg}");

    // Block 1: Uint8 IQ tone at -200 kHz after sequence jump (10 -> 14 => discontinuity).
    let b1 = spy.read_block(block_samples).expect("spy b1");
    assert!(b1.discontinuity);
    let out1 = chan.process_block(&b1);
    assert!(out1.iter().all(|o| o.discontinuity));
    let p1_pos = out1
        .iter()
        .find(|o| o.slice_id == id_pos)
        .expect("pos")
        .power_dbfs;
    let p1_neg = out1
        .iter()
        .find(|o| o.slice_id == id_neg)
        .expect("neg")
        .power_dbfs;
    assert!(p1_neg > p1_pos + 20.0, "block 1: {p1_neg} vs {p1_pos}");

    let am_audio = &out1.iter().find(|o| o.slice_id == id_am).expect("am").audio;
    rec.write_samples(am_audio).expect("write f32");
    assert_eq!(rec.finalize().expect("finalize f32"), am_audio.len() as u64);
    let wav_bytes = fs::read(wav_path).expect("read f32 wav");
    assert_eq!(u16::from_le_bytes([wav_bytes[20], wav_bytes[21]]), 3);
}

#[test]
fn spyserver_multi_vfo_discontinuity_watch_preemption_and_wav_f32() {
    let mut temps = TempPaths::new();
    let log_path = temps.alloc("spyserver-watch", "jsonl");
    let wav_path = temps.alloc("spyserver-audio", "wav");
    let center_freq_hz = 145_700_000_u64;
    let stream_rate_hz = 1_024_000_u32;
    let block_samples = 4096usize;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind spyserver mock");
    let server = spawn_mock_spyserver(
        listener.try_clone().expect("clone listener"),
        block_samples,
        stream_rate_hz,
    );
    let mut spy = SpyServerSource::connect(listener.local_addr().expect("addr")).expect("connect");
    let dev_id = spy.info().id.clone();
    assert_eq!(
        spy.device_info().device_type,
        SpyServerDeviceType::AirspyOne
    );
    spy.tune(center_freq_hz).expect("tune spy");
    spy.set_sample_rate(stream_rate_hz).expect("sr spy");
    assert_eq!(spy.effective_sample_rate_hz(), stream_rate_hz);
    spy.set_gain(Some(12.0)).expect("gain spy");

    let mut arbiter = DeviceArbiter::new();
    arbiter.register_device(spy.info().clone());
    let warned: Arc<Mutex<Vec<(u32, f64)>>> = Arc::new(Mutex::new(Vec::new()));
    let warned_hook = Arc::clone(&warned);

    let mut watch_cfg = WatchConfig::new(&dev_id, ItuRegion::ItuR1Es, center_freq_hz);
    watch_cfg.idle_sample_rate_hz = stream_rate_hz;
    watch_cfg.sat_sample_rate_hz = stream_rate_hz;
    watch_cfg.decoder_ids = vec!["aprs".to_string(), "cw".to_string()];
    let mut watch = WatchMachine::new(watch_cfg)
        .expect("watch machine")
        .with_ui_warn_hook(Box::new(move |pass, dt| {
            warned_hook
                .lock()
                .expect("warn lock")
                .push((pass.norad_id, dt));
        }))
        .with_event_log(Box::new(JsonlEventLog::open(&log_path).expect("jsonl")));
    watch.set_scheduled_passes(vec![PassWindow {
        name: "METEOR-M2 4".to_string(),
        norad_id: 59051,
        aos_unix_s: 1_000.0,
        tca_unix_s: 1_300.0,
        los_unix_s: 1_600.0,
        max_elevation_deg: 68.0,
        aos_azimuth_deg: 175.0,
        los_azimuth_deg: 355.0,
        downlink_freq_hz: 137_900_000.0,
    }]);
    assert!(matches!(
        watch.start(&mut arbiter, 900.0).expect("watch start").event,
        WatchEventKind::Started { .. }
    ));

    let mut chan =
        MultiVfoChannelizer::new(center_freq_hz, stream_rate_hz, block_samples).expect("chan");
    let ids = attach_spyserver_test_vfos(&mut arbiter, &mut chan, &dev_id, center_freq_hz);
    verify_spyserver_blocks_and_record_f32(&mut spy, &mut chan, ids, block_samples, &wav_path);

    exercise_watch_preemption_cycle(&mut watch, &mut arbiter, &mut chan, &dev_id, &warned);
    let events: Vec<WatchEvent> = fs::read_to_string(&log_path)
        .expect("read jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).expect("parse WatchEvent JSONL"))
        .collect();
    assert_eq!(events.len(), 5);
    assert_eq!(
        server.join().expect("spyserver join"),
        vec![
            (SETTING_STREAMING_MODE, STREAM_MODE_IQ_ONLY),
            (SETTING_IQ_FORMAT, STREAM_FORMAT_INT16),
            (SETTING_IQ_FREQUENCY, 145_700_000),
            (SETTING_IQ_DECIMATION, 3),
            (SETTING_GAIN, 12),
            (SETTING_STREAMING_ENABLED, 1),
        ]
    );
}

fn replay_sigmf_to_cw_events(
    replay_stem: &std::path::Path,
    expected_samples: usize,
    sample_rate_hz: u32,
) -> Vec<cq_decoders::DecodedEvent> {
    let mut sigmf = SigMfSource::open(replay_stem).expect("reopen sigmf");
    assert_eq!(sigmf.meta().global.version, "1.0.0");
    assert_eq!(sigmf.meta().annotations.len(), 1);
    assert_eq!(
        sigmf.meta().annotations[0].label.as_deref(),
        Some("watch-sat-prewarn")
    );

    let mut cw_dec = DecoderRegistry
        .create_streaming("cw")
        .expect("create cw decoder");
    let mut events = Vec::new();
    let mut remaining = expected_samples;
    while remaining > 0 {
        let blk = sigmf.read_block(remaining.min(2048)).expect("read sigmf");
        let audio: Vec<f32> = blk.samples.iter().map(|c| c.re).collect();
        events.extend(cw_dec.push_audio_or_iq(&audio, sample_rate_hz));
        remaining -= blk.samples.len();
    }
    events
}

#[test]
fn watch_session_replay_to_decoder_smoke_test() {
    let mut temps = TempPaths::new();
    let replay_stem = temps.alloc("replay-cw", "");

    let dev = DeviceInfo {
        id: "sim:cw-watch".to_string(),
        label: "Loopback Sim RX".to_string(),
        driver: "sim".to_string(),
        min_freq_hz: 100_000,
        max_freq_hz: 1_800_000_000,
        max_sample_rate_hz: 2_400_000,
        role: DeviceRole::Sentinel,
        can_tx: false,
    };

    let mut arbiter = DeviceArbiter::new();
    arbiter.register_device(dev);

    let mut cfg = WatchConfig::new("sim:cw-watch", ItuRegion::ItuR1Es, 7_020_000);
    cfg.idle_sample_rate_hz = 12_000;
    cfg.decoder_ids = vec!["cw".to_string()];
    let mut watch = WatchMachine::new(cfg)
        .expect("watch")
        .with_event_log(Box::new(MemoryEventLog::new()));
    watch.set_scheduled_passes(vec![PassWindow {
        name: "ISS".to_string(),
        norad_id: 25544,
        aos_unix_s: 500.0,
        tca_unix_s: 600.0,
        los_unix_s: 700.0,
        max_elevation_deg: 45.0,
        aos_azimuth_deg: 210.0,
        los_azimuth_deg: 40.0,
        downlink_freq_hz: 145_800_000.0,
    }]);
    watch.start(&mut arbiter, 400.0).expect("start watch");

    // 15 s bounded InstantReplayBuffer at 12 kHz (Cf32Le).
    let replay_sr = 12_000_u32;
    let mut replay = InstantReplayBuffer::new(InstantReplayConfig::new(
        15,
        replay_sr,
        7_020_000,
        SigMfDataType::Cf32Le,
    ))
    .expect("replay buffer");

    // Synthesize CW beacon into IQ blocks and stream through the replay ring buffer.
    let cw_audio = synthesize_cw_audio(replay_sr, 656.0, 20.0, "CQ CQ DE EA4URE");
    assert!(cw_audio.len() < replay.capacity_samples());
    for (seq, chunk) in cw_audio.chunks(1024).enumerate() {
        let samples: Vec<Complex32> = chunk.iter().map(|&x| Complex32::new(x, 0.0)).collect();
        let ts_ns = seq as u64 * 1024 * 1_000_000_000 / u64::from(replay_sr);
        replay.push_block(&IqBlock::new(
            samples, 7_020_000, replay_sr, ts_ns, seq as u64, false,
        ));
    }

    // Trigger SigMF replay dump when WatchMachine enters SatPreWarn.
    let trigger_events = watch.tick(&mut arbiter, 480.0).expect("tick trigger");
    assert_eq!(trigger_events.len(), 1);
    assert!(matches!(
        trigger_events[0].event,
        WatchEventKind::SatPreWarn {
            norad_id: 25544,
            ..
        }
    ));

    let summary = replay
        .dump_last(&replay_stem, 15.0, Some("watch-sat-prewarn"))
        .expect("dump replay sigmf");
    temps.track(PathBuf::from(&summary.meta_path));
    temps.track(PathBuf::from(&summary.data_path));
    assert_eq!(summary.sample_rate_hz, replay_sr);
    assert_eq!(summary.center_freq_hz, 7_020_000);
    assert_eq!(summary.samples_written, cw_audio.len() as u64);

    let events = replay_sigmf_to_cw_events(&replay_stem, cw_audio.len(), replay_sr);
    assert!(
        events.iter().any(|ev| {
            ev.payload
                .get("text")
                .and_then(|v| v.as_str())
                .is_some_and(|t| t.contains("EA4URE"))
        }),
        "expected CW decoder to recover EA4URE from SigMF replay, got: {events:?}"
    );

    watch.stop(&mut arbiter, 490.0).expect("stop watch");
    assert!(arbiter.active_lease("sim:cw-watch").is_none());
}

#[test]
fn tx_safety_interlock_rejects_out_of_band_through_tx_pipeline() {
    let tx_dev = DeviceInfo {
        id: "pluto:tx-sim".to_string(),
        label: "PlutoSDR TX Sim".to_string(),
        driver: "sim".to_string(),
        min_freq_hz: 70_000_000,
        max_freq_hz: 6_000_000_000,
        max_sample_rate_hz: 20_000_000,
        role: DeviceRole::Shared,
        can_tx: true,
    };

    let mut arbiter = DeviceArbiter::new();
    arbiter.register_device(tx_dev);
    arbiter
        .acquire_lease(
            "pluto:tx-sim",
            "ui",
            LeasePriority::Ui,
            145_775_000,
            2_000_000,
        )
        .expect("ui lease");

    // ITU-R1 (Spain) must reject out-of-band frequencies and keep pipeline Disarmed.
    let mut tx_r1 = TxPipeline::new(ItuRegion::ItuR1Es);
    assert_eq!(tx_r1.state(), TxPipelineState::Disarmed);
    assert_eq!(tx_r1.start_tx(0, None), Err(TxPipelineError::NotArmed));
    for forbidden_hz in [
        100_000_000_u64,
        108_000_000,
        146_500_000,
        7_250_000,
        429_999_999,
    ] {
        let err = tx_r1.arm(forbidden_hz);
        assert_eq!(
            err,
            Err(TxPipelineError::Safety(HwError::TxOutOfBand {
                region: ItuRegion::ItuR1Es,
                freq_hz: forbidden_hz,
            })),
            "expected ItuR1Es interlock to reject {forbidden_hz} Hz"
        );
        assert_eq!(tx_r1.state(), TxPipelineState::Disarmed);
    }

    // ITU-R2 (US) allows 146.520 MHz & 7.250 MHz, but still rejects airband and >148 MHz.
    let mut tx_r2 = TxPipeline::new(ItuRegion::ItuR2Us);
    assert!(tx_r2.arm(146_520_000).is_ok());
    assert!(tx_r2.arm(7_250_000).is_ok());
    assert!(matches!(
        tx_r2.arm(148_500_000),
        Err(TxPipelineError::Safety(HwError::TxOutOfBand {
            region: ItuRegion::ItuR2Us,
            freq_hz: 148_500_000,
        }))
    ));

    // Legal ITU-R1 TX arms, preempts Ui lease with Tx priority, denies SatPass, then aborts on deadman.
    tx_r1.arm(145_775_000).expect("arm legal 2m");
    tx_r1
        .start_tx(1_000, Some((&mut arbiter, "pluto:tx-sim", 2_000_000)))
        .expect("start tx");
    assert_eq!(
        tx_r1.state(),
        TxPipelineState::Transmitting {
            freq_hz: 145_775_000
        }
    );
    assert_eq!(
        arbiter
            .active_lease("pluto:tx-sim")
            .expect("tx lease")
            .priority,
        LeasePriority::Tx
    );
    assert_eq!(
        arbiter.acquire_lease(
            "pluto:tx-sim",
            "sat-pass",
            LeasePriority::SatPass,
            137_900_000,
            2_000_000
        ),
        Err(ArbiterError::LeaseDenied {
            device_id: "pluto:tx-sim".to_string(),
            held_by: "tx-pipeline".to_string(),
            held_priority: LeasePriority::Tx,
        })
    );
    assert!(tx_r1.heartbeat(1_400).is_ok());
    assert!(matches!(
        tx_r1.check_limits(1_901),
        Err(TxPipelineError::Safety(HwError::DeadmanExpired {
            idle_ms: 501,
            timeout_ms: 500,
        }))
    ));
    assert_eq!(tx_r1.state(), TxPipelineState::Aborted);
    tx_r1.stop(Some(&mut arbiter));
    assert_eq!(tx_r1.state(), TxPipelineState::Disarmed);
    assert!(arbiter.active_lease("pluto:tx-sim").is_none());
}
