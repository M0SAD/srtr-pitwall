//! Ses çıkışı: kayıtlı sesleri (ses paketi, wav/ogg) art arda çalar, uyarı bipleri ve
//! yanındaki araç için sola/sağa yönlendirilmiş ton üretir. Tek bir arka plan iş parçacığı.

use rodio::source::{ChannelVolume, SineWave, Source};
use rodio::{Decoder, OutputStream, Sink};
use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub enum Cmd {
    /// Ses parçalarını art arda çal. `spotter` sesleri mühendisi keser ve önceliklidir.
    /// `sub`: altyazı kimliği (bkz. `voicesub`; 0: altyazı yok)
    Say {
        parts: Vec<PathBuf>,
        spotter: bool,
        volume: f32,
        sub: u64,
    },
    /// Kısa bip
    Beep {
        freq: f32,
        ms: u64,
        volume: f32,
        pan: f32,
    },
    /// Yumuşak nota: yavaş girer ve sönerek biter (bildirim sesleri); art arda gönderilenler sırayla çalar
    Note { freq: f32, ms: u64, volume: f32 },
    /// Sürekli ton (yanında araç): None durdurur. pan -1 sol, 1 sağ
    Alongside(Option<(f32, f32, f32)>),
    /// Çıkış cihazı (ad; boş: Windows varsayılanı). Aynı cihaz yeniden gönderilirse hiçbir şey olmaz.
    Device(String),
    /// Kısa ses kaydı (WAV / OGG baytları; korna): kendi kanalında hemen çalar, diğerleriyle karışır.
    /// pan -1 sol, 1 sağ. Aynı anda en çok `MAX_CLIPS` kayıt çalar (fazlası atlanır).
    Clip { bytes: std::sync::Arc<Vec<u8>>, volume: f32, pan: f32 },
}

static TX: OnceLock<Sender<Cmd>> = OnceLock::new();
/// Aynı anda çalabilecek en çok kısa kayıt (korna)
const MAX_CLIPS: usize = 4;
/// Mühendis ya da spotter şu an konuşuyor mu (ses iş parçacığı en geç 100 ms'de bir günceller)
static BUSY: AtomicBool = AtomicBool::new(false);

/// Varsayılan ses çıkışı açılamadı (ses iş parçacığı komutları sessizce tüketiyor)
static NO_DEVICE: AtomicBool = AtomicBool::new(false);

pub fn no_device() -> bool {
    NO_DEVICE.load(Ordering::Relaxed)
}

/// Ses kanalı meşgul mü: sesli mühendis kuyruğu bir sonraki mesajı bunun bitmesini bekleyerek gönderir
pub fn busy() -> bool {
    BUSY.load(Ordering::Relaxed)
}

/// Ses iş parçacığını (ilk çağrıda) başlatır ve komut gönderir.
pub fn send(cmd: Cmd) {
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel::<Cmd>();
        std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || crate::crashlog::supervise("audio", || run(&rx)))
            .expect("ses iş parçacığı başlatılamadı");
        tx
    });
    let _ = tx.send(cmd);
}

fn pan_volumes(pan: f32, volume: f32) -> Vec<f32> {
    let p = pan.clamp(-1.0, 1.0);
    let l = volume * (1.0 - p.max(0.0));
    let r = volume * (1.0 + p.min(0.0));
    vec![l, r]
}

/// Açık ses çıkışı: akış ve üzerindeki kanallar
struct Out {
    _stream: OutputStream,
    handle: rodio::OutputStreamHandle,
    voice: Sink,
    spotter: Sink,
    fx: Sink,
    /// Açıldığı anki cihaz adı (Windows varsayılanı izlenirken değişiklik bununla anlaşılır)
    opened: String,
}

fn default_name() -> String {
    use rodio::cpal::traits::HostTrait;
    use rodio::DeviceTrait;
    rodio::cpal::default_host()
        .default_output_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default()
}

/// Cihazı aç ("" = Windows varsayılanı). Adlı cihaz bulunamazsa / açılamazsa varsayılana düşülür.
fn open_out(name: &str) -> Option<Out> {
    use rodio::cpal::traits::HostTrait;
    use rodio::DeviceTrait;
    let dev = if name.is_empty() {
        None
    } else {
        rodio::cpal::default_host()
            .output_devices()
            .ok()
            .and_then(|mut it| it.find(|d| d.name().map(|n| n == name).unwrap_or(false)))
    };
    let (opened, res) = match dev {
        Some(d) => match OutputStream::try_from_device(&d) {
            Ok(x) => (name.to_string(), Ok(x)),
            Err(_) => (default_name(), OutputStream::try_default()),
        },
        None => (default_name(), OutputStream::try_default()),
    };
    let (s, h) = res.ok()?;
    let (Ok(v), Ok(sp), Ok(f)) = (Sink::try_new(&h), Sink::try_new(&h), Sink::try_new(&h)) else {
        return None;
    };
    Some(Out {
        _stream: s,
        handle: h,
        voice: v,
        spotter: sp,
        fx: f,
        opened,
    })
}

/// Çalan ses bu süreyi (kayıtların toplamı + pay) aşarsa çıkış takılmış sayılır
fn stuck_after(total: Option<Duration>) -> Duration {
    total
        .filter(|t| !t.is_zero())
        .map(|t| t.min(Duration::from_secs(60)) + Duration::from_secs(4))
        .unwrap_or(Duration::from_secs(20))
}

fn run(rx: &Receiver<Cmd>) {
    // Ses iş parçacığı yeniden başlatıldıysa eski "meşgul" durumu kalmasın (mühendis sonsuza dek beklerdi)
    BUSY.store(false, Ordering::Relaxed);
    // Seçili çıkış cihazı ("" = Windows varsayılanı)
    let mut device = String::new();
    // Ses cihazı açılamadıysa (program cihaz hazır olmadan açıldı, kulaklık takılı değildi …) birkaç saniyede bir
    // yeniden denenir. Önceden ilk denemede açılamazsa program kapatılıp açılana kadar hiç ses çıkmıyordu.
    let mut out = open_out(&device);
    let mut last_try = Instant::now();
    let mut last_check = Instant::now();
    NO_DEVICE.store(out.is_none(), Ordering::Relaxed);
    let mut tone: Option<Sink> = None;
    // Çalan kısa kayıtlar (bitenler her yeni kayıtta atılır)
    let mut clips: Vec<Sink> = Vec::new();
    let mut tone_key: Option<(i32, i32, i32)> = None;

    // Altyazı: son gönderilen mesajın kimliği ve kanalın bir önceki durumu
    let mut last_sub: u64 = 0;
    let mut was_busy = false;
    // Çalan sesin en geç bitmesi gereken an: geçilirse çıkış takılmıştır (cihaz çıkarıldı, Windows varsayılan
    // cihazı değiştirdi, ses sürücüsü yeniden başladı). Önceden kanal "meşgul" kalıyor, sesli mühendis program
    // yeniden açılana kadar hiç konuşmuyordu.
    let mut deadline: Option<Instant> = None;

    loop {
        let busy_now = out
            .as_ref()
            .is_some_and(|o| !o.voice.empty() || !o.spotter.empty());
        let now = Instant::now();
        let stuck = busy_now && deadline.is_some_and(|d| now > d);
        // Boştayken arada bir: Windows varsayılan cihazı değiştiyse (kulaklık takıldı, oyun / VR başka cihaza
        // geçirdi) yenisini aç
        let moved = !busy_now
            && device.is_empty()
            && out.is_some()
            && now.duration_since(last_check) >= Duration::from_secs(5)
            && {
                last_check = now;
                out.as_ref().is_some_and(|o| {
                    let d = default_name();
                    !d.is_empty() && d != o.opened
                })
            };
        if stuck || moved || (out.is_none() && now.duration_since(last_try) >= Duration::from_secs(3)) {
            last_try = now;
            if stuck {
                crate::crashlog::note("ses: çıkış takıldı, cihaz yeniden açılıyor");
            }
            if let Some(t) = tone.take() {
                t.stop();
            }
            tone_key = None;
            clips.clear();
            // Önce eskisini bırak (bazı sürücüler aynı cihazın ikinci kez açılmasına izin vermez)
            if stuck || moved {
                drop(out.take());
            }
            out = open_out(&device);
            NO_DEVICE.store(out.is_none(), Ordering::Relaxed);
            deadline = None;
            continue;
        }
        BUSY.store(busy_now, Ordering::Relaxed);
        if was_busy && !busy_now {
            deadline = None;
            if last_sub != 0 {
                crate::voicesub::end(last_sub);
            }
        }
        was_busy = busy_now;
        // Ses çalarken bitişi yakalamak için 100 ms'de bir yoklanır; boştayken cihaz denetimi için seyrek uyanılır
        let wait = if busy_now {
            Duration::from_millis(100)
        } else if out.is_none() {
            Duration::from_secs(3)
        } else {
            Duration::from_secs(5)
        };
        let cmd = match rx.recv_timeout(wait) {
            Ok(c) => c,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if let Cmd::Device(name) = &cmd {
            if *name == device && out.is_some() {
                continue;
            }
            device = name.clone();
            if let Some(t) = tone.take() {
                t.stop();
            }
            tone_key = None;
            clips.clear();
            deadline = None;
            // Eski akıştaki sesler akışla birlikte kapanır; yenileri yeni cihazda çalar
            drop(out.take());
            out = open_out(&device);
            last_try = Instant::now();
            NO_DEVICE.store(out.is_none(), Ordering::Relaxed);
            continue;
        }
        // Cihaz yok: komutları sessizce tüket (yeniden deneme yukarıda)
        let Some(o) = out.as_ref() else {
            if let Cmd::Say { sub, .. } = cmd {
                if sub != 0 {
                    crate::voicesub::end(sub);
                }
            }
            continue;
        };
        match cmd {
            Cmd::Device(_) => {}
            Cmd::Say {
                parts,
                spotter: is_spotter,
                volume,
                sub,
            } => {
                let sink = if is_spotter { &o.spotter } else { &o.voice };
                if is_spotter {
                    // Eski spotter mesajı artık geçersiz: yenisi hemen çalsın. Spotter en önceliklidir:
                    // konuşan mühendisi de keser.
                    sink.clear();
                    sink.play();
                    o.voice.clear();
                    o.voice.play();
                    deadline = None;
                } else if sink.len() > 6 {
                    // Kuyruk çok uzadıysa eskileri at
                    sink.clear();
                    sink.play();
                    deadline = None;
                }
                sink.set_volume(volume.clamp(0.0, 2.0));
                // Kayıtların toplam süresi (hepsi biliniyorsa altyazı süresi düzeltilir)
                let mut total = Some(Duration::ZERO);
                for p in parts {
                    let Ok(f) = File::open(&p) else { continue };
                    if let Ok(src) = Decoder::new(BufReader::new(f)) {
                        total = match (total, src.total_duration()) {
                            (Some(t), Some(d)) => Some(t + d),
                            _ => None,
                        };
                        sink.append(src);
                    }
                }
                let busy_now = !o.voice.empty() || !o.spotter.empty();
                BUSY.store(busy_now, Ordering::Relaxed);
                if busy_now {
                    let base = deadline.filter(|d| *d > Instant::now()).unwrap_or_else(Instant::now);
                    deadline = Some(base + stuck_after(total));
                }
                if sub != 0 {
                    last_sub = sub;
                    if !busy_now {
                        // Hiçbir kayıt çözülemedi: altyazı ekranda kalmasın
                        crate::voicesub::end(sub);
                    } else if let Some(t) = total.filter(|t| !t.is_zero()) {
                        crate::voicesub::duration(sub, t.as_millis().min(60_000) as u32);
                    }
                }
                was_busy = busy_now;
            }
            Cmd::Beep {
                freq,
                ms,
                volume,
                pan,
            } => {
                let src = SineWave::new(freq)
                    .take_duration(Duration::from_millis(ms))
                    .fade_in(Duration::from_millis(8));
                o.fx.append(ChannelVolume::new(src, pan_volumes(pan, volume * 0.5)));
            }
            Cmd::Note { freq, ms, volume } => {
                let d = Duration::from_millis(ms);
                let src = SineWave::new(freq)
                    .take_duration(d)
                    .fade_in(Duration::from_millis(18))
                    .linear_gain_ramp(d, 1.0, 0.0, true);
                o.fx.append(ChannelVolume::new(src, pan_volumes(0.0, volume * 0.5)));
            }
            Cmd::Clip { bytes, volume, pan } => {
                crate::crashlog::crumb("audio:clip");
                clips.retain(|s| !s.empty());
                if clips.len() >= MAX_CLIPS {
                    continue;
                }
                let Ok(src) = Decoder::new(std::io::Cursor::new(bytes.as_ref().clone())) else {
                    continue;
                };
                // En çok 6 sn (bozuk / uzun dosya kanalı tutmasın)
                let src = src.take_duration(Duration::from_secs(6));
                if let Ok(sink) = Sink::try_new(&o.handle) {
                    sink.set_volume(volume.clamp(0.0, 2.0));
                    if pan.abs() > 0.01 {
                        sink.append(ChannelVolume::new(src, pan_volumes(pan, 1.0)));
                    } else {
                        sink.append(src);
                    }
                    clips.push(sink);
                }
            }
            Cmd::Alongside(state) => {
                let key = state.map(|(pan, freq, vol)| {
                    ((pan * 10.0) as i32, freq as i32, (vol * 100.0) as i32)
                });
                if key == tone_key {
                    continue;
                }
                tone_key = key;
                if let Some(s) = tone.take() {
                    s.stop();
                }
                if let Some((pan, freq, vol)) = state {
                    if let Ok(s) = Sink::try_new(&o.handle) {
                        let src = SineWave::new(freq).fade_in(Duration::from_millis(40));
                        s.append(ChannelVolume::new(src, pan_volumes(pan, vol * 0.35)));
                        tone = Some(s);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stuck_limits() {
        assert_eq!(stuck_after(None), Duration::from_secs(20));
        assert_eq!(stuck_after(Some(Duration::ZERO)), Duration::from_secs(20));
        assert_eq!(stuck_after(Some(Duration::from_secs(3))), Duration::from_secs(7));
        assert_eq!(stuck_after(Some(Duration::from_secs(600))), Duration::from_secs(64));
    }

    #[test]
    fn pan() {
        assert_eq!(pan_volumes(0.0, 1.0), vec![1.0, 1.0]);
        assert_eq!(pan_volumes(-1.0, 1.0), vec![1.0, 0.0]);
        assert_eq!(pan_volumes(1.0, 1.0), vec![0.0, 1.0]);
    }
}
