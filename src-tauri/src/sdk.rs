#![cfg_attr(not(windows), allow(dead_code))]
//! iRacing SDK okuyucu.
//!
//! iRacing verisini `Local\IRSDKMemMapFileName` adlı paylaşımlı bellekte yayınlar.
//! Bu modülün ayrıştırma kısmı platformdan bağımsızdır (bayt dilimleri üzerinde çalışır),
//! böylece testler Windows olmadan da çalışır. Belleği açan kısım sadece Windows'ta derlenir.
//!
//! Bellek düzeni (irsdk_defines.h):
//!   header (112 bayt)
//!     int ver, status, tickRate, sessionInfoUpdate, sessionInfoLen, sessionInfoOffset,
//!         numVars, varHeaderOffset, numBuf, bufLen, pad[2]
//!     varBuf[4] { int tickCount, bufOffset, pad[2] }
//!   varHeader[numVars] (144 bayt) { int type, offset, count; bool countAsTime; pad[3];
//!                                   char name[32], desc[64], unit[32] }

use crate::model::{Frame, MAX_CARS};

pub const HEADER_SIZE: usize = 112;
pub const VAR_HEADER_SIZE: usize = 144;
pub const STATUS_CONNECTED: i32 = 1;

// Değişken tipleri
pub const T_CHAR: u8 = 0;
pub const T_BOOL: u8 = 1;
pub const T_INT: u8 = 2;
pub const T_BITFIELD: u8 = 3;
pub const T_FLOAT: u8 = 4;
pub const T_DOUBLE: u8 = 5;

#[inline]
/// iRacing session YAML'ını çözer. Metin UTF-8'dir ("Şimşek", "Türkiye"); ama içinde tek bir geçersiz bayt bile
/// (ör. eski Latin-1 ile yazılmış bir sürücü / takım adı) olunca önceden metnin tamamı Latin-1 okunuyor ve bütün
/// UTF-8 adlar bozuluyordu ("Yunus ÅimÅek"). Artık geçerli UTF-8 parçaları olduğu gibi kalır, yalnızca geçersiz
/// baytlar Windows-1252 harfi sayılır.
pub fn decode_yaml(bytes: &[u8]) -> String {
    const CP1252: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”',
        '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    let mut out = String::with_capacity(bytes.len());
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                out.push_str(s);
                break;
            }
            Err(e) => {
                let ok = e.valid_up_to();
                out.push_str(std::str::from_utf8(&rest[..ok]).unwrap_or_default());
                let bad = e.error_len().unwrap_or(rest.len() - ok).max(1);
                for &b in &rest[ok..ok + bad] {
                    out.push(if (0x80..0xa0).contains(&b) { CP1252[(b - 0x80) as usize] } else { b as char });
                }
                rest = &rest[ok + bad..];
            }
        }
    }
    out
}

fn rd_i32(b: &[u8], off: usize) -> i32 {
    match b.get(off..off + 4) {
        Some(s) => i32::from_le_bytes([s[0], s[1], s[2], s[3]]),
        None => 0,
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Header {
    pub ver: i32,
    pub status: i32,
    pub tick_rate: i32,
    pub session_info_update: i32,
    pub session_info_len: i32,
    pub session_info_offset: i32,
    pub num_vars: i32,
    pub var_header_offset: i32,
    pub num_buf: i32,
    pub buf_len: i32,
    pub bufs: [(i32, i32); 4], // (tickCount, bufOffset)
}

impl Header {
    pub fn parse(b: &[u8]) -> Option<Header> {
        if b.len() < HEADER_SIZE {
            return None;
        }
        let mut h = Header {
            ver: rd_i32(b, 0),
            status: rd_i32(b, 4),
            tick_rate: rd_i32(b, 8),
            session_info_update: rd_i32(b, 12),
            session_info_len: rd_i32(b, 16),
            session_info_offset: rd_i32(b, 20),
            num_vars: rd_i32(b, 24),
            var_header_offset: rd_i32(b, 28),
            num_buf: rd_i32(b, 32),
            buf_len: rd_i32(b, 36),
            bufs: [(0, 0); 4],
        };
        for i in 0..4 {
            let base = 48 + i * 16;
            h.bufs[i] = (rd_i32(b, base), rd_i32(b, base + 4));
        }
        Some(h)
    }

    pub fn connected(&self) -> bool {
        self.status & STATUS_CONNECTED != 0
    }

    /// En son yazılan tamponun indeksi.
    pub fn latest_buf(&self) -> usize {
        let n = (self.num_buf.clamp(1, 4)) as usize;
        let mut best = 0;
        for i in 1..n {
            if self.bufs[i].0 > self.bufs[best].0 {
                best = i;
            }
        }
        best
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VarRef {
    pub ty: u8,
    pub offset: usize,
    pub count: usize,
}

/// İsimden bağımsız, önceden çözülmüş değişken konumları.
/// Her karede isim araması yapılmaz; bağlantı başına bir kez oluşturulur.
#[derive(Debug, Default, Clone)]
pub struct VarIndex {
    pub session_time: Option<VarRef>,
    pub session_time_remain: Option<VarRef>,
    pub session_laps_remain: Option<VarRef>,
    pub session_num: Option<VarRef>,
    pub session_state: Option<VarRef>,
    pub session_flags: Option<VarRef>,
    pub player_car_idx: Option<VarRef>,
    pub speed: Option<VarRef>,
    pub rpm: Option<VarRef>,
    pub gear: Option<VarRef>,
    pub throttle: Option<VarRef>,
    pub brake: Option<VarRef>,
    pub clutch: Option<VarRef>,
    pub steer: Option<VarRef>,
    pub ffb_max: Option<VarRef>,
    pub ffb_pct: Option<VarRef>,
    pub ffb_torque: Option<VarRef>,
    pub ffb_peak: Option<VarRef>,
    pub abs_active: Option<VarRef>,
    pub lat_accel: Option<VarRef>,
    /// Konum (yalnızca .ibt dosyasında): Lat / Lon (derece, double)
    pub lat: Option<VarRef>,
    pub lon: Option<VarRef>,
    pub long_accel: Option<VarRef>,
    pub fuel_level: Option<VarRef>,
    pub fuel_pct: Option<VarRef>,
    pub lap: Option<VarRef>,
    pub lap_completed: Option<VarRef>,
    pub lap_dist_pct: Option<VarRef>,
    pub lap_cur: Option<VarRef>,
    pub lap_last: Option<VarRef>,
    pub lap_best: Option<VarRef>,
    pub delta_best: Option<VarRef>,
    pub delta_best_ok: Option<VarRef>,
    pub delta_session: Option<VarRef>,
    pub delta_session_ok: Option<VarRef>,
    pub delta_optimal: Option<VarRef>,
    pub delta_optimal_ok: Option<VarRef>,
    pub car_left_right: Option<VarRef>,
    pub on_pit_road: Option<VarRef>,
    pub is_on_track: Option<VarRef>,
    pub is_in_garage: Option<VarRef>,
    pub garage_visible: Option<VarRef>,
    pub replay: Option<VarRef>,
    pub replay_end: Option<VarRef>,
    pub replay_frame: Option<VarRef>,
    pub replay_session_num: Option<VarRef>,
    pub replay_session_time: Option<VarRef>,
    pub cam_car_idx: Option<VarRef>,
    pub cam_group: Option<VarRef>,
    pub air_temp: Option<VarRef>,
    pub track_temp: Option<VarRef>,
    pub incidents: Option<VarRef>,
    pub track_wetness: Option<VarRef>,
    pub brake_bias: Option<VarRef>,
    pub tc: Option<VarRef>,
    pub abs_setting: Option<VarRef>,
    pub oil_temp: Option<VarRef>,
    pub water_temp: Option<VarRef>,
    pub pit_limiter: Option<VarRef>,
    pub engine_warnings: Option<VarRef>,
    pub c_lap: Option<VarRef>,
    pub c_lap_completed: Option<VarRef>,
    pub c_pct: Option<VarRef>,
    pub c_position: Option<VarRef>,
    pub c_class_position: Option<VarRef>,
    pub c_on_pit: Option<VarRef>,
    pub c_est_time: Option<VarRef>,
    pub c_last: Option<VarRef>,
    pub c_best: Option<VarRef>,
    pub c_surface: Option<VarRef>,
    pub c_f2: Option<VarRef>,
    pub c_tire: Option<VarRef>,
    pub c_gear: Option<VarRef>,
    pub c_flags: Option<VarRef>,
    pub yaw_north: Option<VarRef>,
    pub vel_x: Option<VarRef>,
    pub vel_y: Option<VarRef>,
    pub wind_dir: Option<VarRef>,
    pub wind_vel: Option<VarRef>,
    pub humidity: Option<VarRef>,
    pub precip: Option<VarRef>,
    pub shift_pct: Option<VarRef>,
    pub sl_live: [Option<VarRef>; 4],
    /// [LF, RF, LR, RR][CL, CM, CR]
    pub tire_temp: [[Option<VarRef>; 3]; 4],
    pub tire_wear: [[Option<VarRef>; 3]; 4],
    pub tire_press: [Option<VarRef>; 4],
    /// Yüzey sıcaklığı [L, M, R] ve sıcak basınç: iRacing bunları kayıtlı telemetriye (.ibt) yazar; canlı veride
    /// varsa (sürüşte değişen değer) onlar kullanılır
    pub tire_surf: [[Option<VarRef>; 3]; 4],
    pub tire_hot_press: [Option<VarRef>; 4],
    /// Tanılama: veride bulunan lastik değişkenlerinin adları
    pub tire_vars: Vec<String>,
    pub tire_compound: Option<VarRef>,
    pub pit_sv_flags: Option<VarRef>,
    pub pit_sv_fuel: Option<VarRef>,
    pub pit_sv_compound: Option<VarRef>,
    pub fast_repairs: Option<VarRef>,
    /// Kalan zorunlu / isteğe bağlı tamir süresi (sn)
    pub pit_repair_left: Option<VarRef>,
    pub pit_opt_repair_left: Option<VarRef>,
    // Hibrit / ERS (sadece bu sistemi olan araçlarda bulunur)
    pub ers_pct: Option<VarRef>,
    pub ers_j: Option<VarRef>,
    pub mguk_lap_deploy_pct: Option<VarRef>,
    pub power_mguk: Option<VarRef>,
    pub power_mguh: Option<VarRef>,
    pub mguk_mode: Option<VarRef>,
    pub mguk_regen_gain: Option<VarRef>,
    pub p2p_count: Option<VarRef>,
    pub p2p_status: Option<VarRef>,
    pub drs_status: Option<VarRef>,
}

impl VarIndex {
    /// `mem` paylaşımlı belleğin başından itibaren en az var header'ları kapsayan dilimdir.
    pub fn build(mem: &[u8], h: &Header) -> VarIndex {
        let mut ix = VarIndex::default();
        let base = h.var_header_offset.max(0) as usize;
        for i in 0..h.num_vars.max(0) as usize {
            let off = base + i * VAR_HEADER_SIZE;
            let Some(vh) = mem.get(off..off + VAR_HEADER_SIZE) else {
                break;
            };
            let ty = rd_i32(vh, 0) as u8;
            let voff = rd_i32(vh, 4).max(0) as usize;
            let count = rd_i32(vh, 8).max(1) as usize;
            let name_raw = &vh[16..48];
            let end = name_raw.iter().position(|&c| c == 0).unwrap_or(32);
            let name = std::str::from_utf8(&name_raw[..end]).unwrap_or("");
            let r = Some(VarRef {
                ty,
                offset: voff,
                count,
            });
            match name {
                "SessionTime" => ix.session_time = r,
                "SessionTimeRemain" => ix.session_time_remain = r,
                "SessionLapsRemainEx" => ix.session_laps_remain = r,
                "SessionNum" => ix.session_num = r,
                "SessionState" => ix.session_state = r,
                "SessionFlags" => ix.session_flags = r,
                "PlayerCarIdx" => ix.player_car_idx = r,
                "Speed" => ix.speed = r,
                "RPM" => ix.rpm = r,
                "Gear" => ix.gear = r,
                "Throttle" => ix.throttle = r,
                "Brake" => ix.brake = r,
                "Clutch" => ix.clutch = r,
                "SteeringWheelAngle" => ix.steer = r,
                "SteeringWheelMaxForceNm" => ix.ffb_max = r,
                "SteeringWheelPctTorque" => ix.ffb_pct = r,
                "SteeringWheelTorque" => ix.ffb_torque = r,
                "SteeringWheelPeakForceNm" => ix.ffb_peak = r,
                "BrakeABSactive" => ix.abs_active = r,
                "LatAccel" => ix.lat_accel = r,
                "Lat" => ix.lat = r,
                "Lon" => ix.lon = r,
                "LongAccel" => ix.long_accel = r,
                "FuelLevel" => ix.fuel_level = r,
                "FuelLevelPct" => ix.fuel_pct = r,
                "Lap" => ix.lap = r,
                "LapCompleted" => ix.lap_completed = r,
                "LapDistPct" => ix.lap_dist_pct = r,
                "LapCurrentLapTime" => ix.lap_cur = r,
                "LapLastLapTime" => ix.lap_last = r,
                "LapBestLapTime" => ix.lap_best = r,
                "LapDeltaToBestLap" => ix.delta_best = r,
                "LapDeltaToBestLap_OK" => ix.delta_best_ok = r,
                "LapDeltaToSessionBestLap" => ix.delta_session = r,
                "LapDeltaToSessionBestLap_OK" => ix.delta_session_ok = r,
                "LapDeltaToOptimalLap" => ix.delta_optimal = r,
                "LapDeltaToOptimalLap_OK" => ix.delta_optimal_ok = r,
                "CarLeftRight" => ix.car_left_right = r,
                "OnPitRoad" => ix.on_pit_road = r,
                "IsOnTrack" => ix.is_on_track = r,
                "IsInGarage" => ix.is_in_garage = r,
                "IsGarageVisible" => ix.garage_visible = r,
                "IsReplayPlaying" => ix.replay = r,
                "ReplayFrameNumEnd" => ix.replay_end = r,
                "ReplayFrameNum" => ix.replay_frame = r,
                "ReplaySessionNum" => ix.replay_session_num = r,
                "ReplaySessionTime" => ix.replay_session_time = r,
                "CamCarIdx" => ix.cam_car_idx = r,
                "CamGroupNumber" => ix.cam_group = r,
                "AirTemp" => ix.air_temp = r,
                "TrackTempCrew" => ix.track_temp = r,
                "PlayerCarMyIncidentCount" => ix.incidents = r,
                "TrackWetness" => ix.track_wetness = r,
                "dcBrakeBias" => ix.brake_bias = r,
                "dcTractionControl" => ix.tc = r,
                "dcABS" => ix.abs_setting = r,
                "OilTemp" => ix.oil_temp = r,
                "WaterTemp" => ix.water_temp = r,
                "EngineWarnings" => ix.engine_warnings = r,
                "dcPitSpeedLimiterToggle" => ix.pit_limiter = r,
                "CarIdxLap" => ix.c_lap = r,
                "CarIdxLapCompleted" => ix.c_lap_completed = r,
                "CarIdxLapDistPct" => ix.c_pct = r,
                "CarIdxPosition" => ix.c_position = r,
                "CarIdxClassPosition" => ix.c_class_position = r,
                "CarIdxOnPitRoad" => ix.c_on_pit = r,
                "CarIdxEstTime" => ix.c_est_time = r,
                "CarIdxLastLapTime" => ix.c_last = r,
                "CarIdxBestLapTime" => ix.c_best = r,
                "CarIdxTrackSurface" => ix.c_surface = r,
                "CarIdxF2Time" => ix.c_f2 = r,
                "CarIdxTireCompound" => ix.c_tire = r,
                "CarIdxGear" => ix.c_gear = r,
                "CarIdxSessionFlags" => ix.c_flags = r,
                "YawNorth" => ix.yaw_north = r,
                "VelocityX" => ix.vel_x = r,
                "VelocityY" => ix.vel_y = r,
                "WindDir" => ix.wind_dir = r,
                "WindVel" => ix.wind_vel = r,
                "RelativeHumidity" => ix.humidity = r,
                "Precipitation" => ix.precip = r,
                "ShiftIndicatorPct" => ix.shift_pct = r,
                "PlayerCarSLFirstRPM" => ix.sl_live[0] = r,
                "PlayerCarSLShiftRPM" => ix.sl_live[1] = r,
                "PlayerCarSLLastRPM" => ix.sl_live[2] = r,
                "PlayerCarSLBlinkRPM" => ix.sl_live[3] = r,
                "PlayerTireCompound" => ix.tire_compound = r,
                "PitSvFlags" => ix.pit_sv_flags = r,
                "PitSvFuel" => ix.pit_sv_fuel = r,
                "PitSvTireCompound" => ix.pit_sv_compound = r,
                "FastRepairAvailable" => ix.fast_repairs = r,
                "PitRepairLeft" => ix.pit_repair_left = r,
                "PitOptRepairLeft" => ix.pit_opt_repair_left = r,
                "EnergyERSBatteryPct" => ix.ers_pct = r,
                "EnergyERSBattery" => ix.ers_j = r,
                "EnergyMGU_KLapDeployPct" => ix.mguk_lap_deploy_pct = r,
                "PowerMGU_K" => ix.power_mguk = r,
                "PowerMGU_H" => ix.power_mguh = r,
                "dcMGUKDeployMode" => ix.mguk_mode = r,
                "dcMGUKRegenGain" => ix.mguk_regen_gain = r,
                "P2P_Count" => ix.p2p_count = r,
                "P2P_Status" => ix.p2p_status = r,
                "DRS_Status" => ix.drs_status = r,
                _ => {
                    // LFtempCL, RRwearM, LRcoldPressure ...
                    const CORNERS: [&str; 4] = ["LF", "RF", "LR", "RR"];
                    if let Some(ci) = CORNERS.iter().position(|c| name.starts_with(c)) {
                        let rest = &name[2..];
                        if rest.starts_with("temp") || rest.starts_with("wear") || rest.contains("ressure") {
                            ix.tire_vars.push(name.to_string());
                        }
                        match rest {
                            "tempL" => ix.tire_surf[ci][0] = r,
                            "tempM" => ix.tire_surf[ci][1] = r,
                            "tempR" => ix.tire_surf[ci][2] = r,
                            "pressure" => ix.tire_hot_press[ci] = r,
                            "tempCL" => ix.tire_temp[ci][0] = r,
                            "tempCM" => ix.tire_temp[ci][1] = r,
                            "tempCR" => ix.tire_temp[ci][2] = r,
                            "wearL" => ix.tire_wear[ci][0] = r,
                            "wearM" => ix.tire_wear[ci][1] = r,
                            "wearR" => ix.tire_wear[ci][2] = r,
                            "coldPressure" => ix.tire_press[ci] = r,
                            _ => {}
                        }
                    }
                }
            }
        }
        ix
    }
}

// ---- Tampondan tipten bağımsız okuma ----

#[inline]
fn elem_size(ty: u8) -> usize {
    match ty {
        T_CHAR | T_BOOL => 1,
        T_DOUBLE => 8,
        _ => 4,
    }
}

#[inline]
pub fn get_f64(buf: &[u8], v: Option<VarRef>, i: usize) -> Option<f64> {
    let v = v?;
    if i >= v.count {
        return None;
    }
    let off = v.offset + i * elem_size(v.ty);
    let s = buf.get(off..off + elem_size(v.ty))?;
    Some(match v.ty {
        T_CHAR | T_BOOL => s[0] as f64,
        T_INT | T_BITFIELD => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64,
        T_FLOAT => f32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64,
        T_DOUBLE => f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]),
        _ => return None,
    })
}

#[inline]
fn f32_or(buf: &[u8], v: Option<VarRef>, d: f32) -> f32 {
    get_f64(buf, v, 0).map(|x| x as f32).unwrap_or(d)
}
#[inline]
fn i32_or(buf: &[u8], v: Option<VarRef>, d: i32) -> i32 {
    get_f64(buf, v, 0).map(|x| x as i32).unwrap_or(d)
}
#[inline]
fn u32_bits(buf: &[u8], v: Option<VarRef>) -> u32 {
    // Bitfield'ları kayıpsız okumak için doğrudan bayttan oku.
    let Some(v) = v else { return 0 };
    buf.get(v.offset..v.offset + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .unwrap_or(0)
}
#[inline]
fn bool_of(buf: &[u8], v: Option<VarRef>) -> bool {
    get_f64(buf, v, 0).map(|x| x != 0.0).unwrap_or(false)
}

/// Telemetri tamponunu normalize edilmiş `Frame` yapısına aktarır. Bellek ayırmaz.
pub fn extract_frame(ix: &VarIndex, buf: &[u8], tick: i32, f: &mut Frame) {
    f.tick = tick;
    let prev_t = if f.replay {
        f.replay_session_time
    } else {
        f.session_time
    };
    f.session_time = get_f64(buf, ix.session_time, 0).unwrap_or(0.0);
    f.session_time_remain = get_f64(buf, ix.session_time_remain, 0).unwrap_or(-1.0);
    f.session_laps_remain = i32_or(buf, ix.session_laps_remain, 32767);
    f.session_num = i32_or(buf, ix.session_num, 0);
    f.session_state = i32_or(buf, ix.session_state, 0);
    f.session_flags = u32_bits(buf, ix.session_flags);
    f.player_idx = i32_or(buf, ix.player_car_idx, -1);
    f.speed = f32_or(buf, ix.speed, 0.0);
    f.rpm = f32_or(buf, ix.rpm, 0.0);
    f.gear = i32_or(buf, ix.gear, 0);
    f.throttle = f32_or(buf, ix.throttle, 0.0);
    f.brake = f32_or(buf, ix.brake, 0.0);
    // iRacing'de Clutch 1 = tam bağlı (pedal bırakılmış). Pedal konumuna çeviriyoruz.
    f.clutch = 1.0 - f32_or(buf, ix.clutch, 1.0);
    f.steer = f32_or(buf, ix.steer, 0.0);
    f.ffb_max_nm = f32_or(buf, ix.ffb_max, -1.0);
    f.ffb_pct = f32_or(buf, ix.ffb_pct, -1.0);
    f.ffb_torque_nm = f32_or(buf, ix.ffb_torque, -1.0);
    f.ffb_peak_nm = f32_or(buf, ix.ffb_peak, -1.0);
    f.abs_active = bool_of(buf, ix.abs_active);
    // iRacing: LatAccel + = sola, LongAccel + = ileri (m/s²)
    f.lat_g = -f32_or(buf, ix.lat_accel, 0.0) / 9.80665;
    f.lat = get_f64(buf, ix.lat, 0).unwrap_or(f64::NAN);
    f.lon = get_f64(buf, ix.lon, 0).unwrap_or(f64::NAN);
    f.long_g = f32_or(buf, ix.long_accel, 0.0) / 9.80665;
    f.fuel_level = f32_or(buf, ix.fuel_level, 0.0);
    f.fuel_pct = f32_or(buf, ix.fuel_pct, 0.0);
    f.lap = i32_or(buf, ix.lap, 0);
    f.lap_completed = i32_or(buf, ix.lap_completed, 0);
    f.lap_dist_pct = f32_or(buf, ix.lap_dist_pct, 0.0);
    f.lap_cur = f32_or(buf, ix.lap_cur, 0.0);
    f.lap_last = f32_or(buf, ix.lap_last, -1.0);
    f.lap_best = f32_or(buf, ix.lap_best, -1.0);
    f.delta_best = f32_or(buf, ix.delta_best, 0.0);
    f.delta_best_ok = bool_of(buf, ix.delta_best_ok);
    f.delta_session = f32_or(buf, ix.delta_session, 0.0);
    f.delta_session_ok = bool_of(buf, ix.delta_session_ok);
    f.delta_optimal = f32_or(buf, ix.delta_optimal, 0.0);
    f.delta_optimal_ok = bool_of(buf, ix.delta_optimal_ok);
    f.car_left_right = i32_or(buf, ix.car_left_right, 0);
    f.on_pit_road = bool_of(buf, ix.on_pit_road);
    f.is_on_track = bool_of(buf, ix.is_on_track);
    f.is_in_garage = bool_of(buf, ix.is_in_garage);
    f.garage_visible = ix.garage_visible.map(|_| bool_of(buf, ix.garage_visible));
    f.replay = bool_of(buf, ix.replay);
    // Kasetin sonuna (canlı ana) 1 saniyeden yakın: izleyici/araç dışı görünüm, gerçek tekrar değil
    f.replay_live = f.replay && ix.replay_end.is_some() && i32_or(buf, ix.replay_end, 0) <= 60;
    f.replay_frame = i32_or(buf, ix.replay_frame, -1);
    f.replay_frame_end = i32_or(buf, ix.replay_end, 0);
    f.replay_session_num = i32_or(buf, ix.replay_session_num, 0);
    f.replay_session_time = get_f64(buf, ix.replay_session_time, 0).unwrap_or(0.0);
    f.cam_car_idx = i32_or(buf, ix.cam_car_idx, -1);
    f.cam_group = i32_or(buf, ix.cam_group, -1);
    // Araçların hızı için (tur yüzdesi değişimi / geçen süre); tekrarda kasetin zamanı
    let now_t = if f.replay {
        f.replay_session_time
    } else {
        f.session_time
    };
    let dt = (now_t - prev_t) as f32;
    f.air_temp = f32_or(buf, ix.air_temp, 0.0);
    f.track_temp = f32_or(buf, ix.track_temp, 0.0);
    f.incidents = i32_or(buf, ix.incidents, 0);
    f.track_wetness = i32_or(buf, ix.track_wetness, 0);
    f.brake_bias = f32_or(buf, ix.brake_bias, -1.0);
    f.tc = f32_or(buf, ix.tc, -1.0);
    f.abs_setting = f32_or(buf, ix.abs_setting, -1.0);
    f.oil_temp = f32_or(buf, ix.oil_temp, -1.0);
    f.water_temp = f32_or(buf, ix.water_temp, -1.0);
    f.engine_warnings = u32_bits(buf, ix.engine_warnings);
    f.yaw_north = f32_or(buf, ix.yaw_north, 0.0);
    f.vel_x = f32_or(buf, ix.vel_x, 0.0);
    f.vel_y = f32_or(buf, ix.vel_y, 0.0);
    f.wind_dir = f32_or(buf, ix.wind_dir, 0.0);
    f.wind_vel = f32_or(buf, ix.wind_vel, 0.0);
    f.humidity = f32_or(buf, ix.humidity, -1.0);
    f.precip = f32_or(buf, ix.precip, -1.0);
    f.shift_pct = f32_or(buf, ix.shift_pct, 0.0);
    for k in 0..4 {
        f.sl_live[k] = f32_or(buf, ix.sl_live[k], 0.0).max(0.0);
    }
    for c in 0..4 {
        for k in 0..3 {
            f.tire_temp[c][k] = f32_or(buf, ix.tire_temp[c][k], 0.0);
            f.tire_wear[c][k] = f32_or(buf, ix.tire_wear[c][k], -1.0);
        }
        f.tire_press[c] = f32_or(buf, ix.tire_press[c], 0.0);
    }
    f.tire_compound = i32_or(buf, ix.tire_compound, -1);
    // iRacing lastik karkas sıcaklığını ve aşınmayı yalnızca pit kutusunda günceller (kayıtlı telemetride bütün oturum
    // boyunca 2 farklı değer); basınç garajdaki soğuk basınç. Ekranlar bunu "pit ölçümü" olarak gösterir.
    // Yüzey sıcaklığı (LFtempL…) veride varsa (kayıtlı .ibt; canlı veride iRacing şu an vermiyor) sürüşte değişir:
    // onunla canlı gösterilir
    let surf = ix.tire_surf.iter().all(|c| c.iter().all(|v| v.is_some()));
    if surf {
        for c in 0..4 {
            for k in 0..3 {
                f.tire_temp[c][k] = f32_or(buf, ix.tire_surf[c][k], 0.0);
            }
            let hot = f32_or(buf, ix.tire_hot_press[c], 0.0);
            if hot > 0.0 {
                f.tire_press[c] = hot;
            }
        }
    }
    f.tire_live = surf;
    f.pit_sv_flags = if ix.pit_sv_flags.is_some() {
        (u32_bits(buf, ix.pit_sv_flags) & 0x7f) as i32
    } else {
        -1
    };
    f.pit_sv_fuel = f32_or(buf, ix.pit_sv_fuel, 0.0);
    f.pit_sv_compound = i32_or(buf, ix.pit_sv_compound, -1);
    f.fast_repairs = i32_or(buf, ix.fast_repairs, -1);
    // Hasar: iRacing bölge bazlı veri vermez; sadece kalan tamir süreleri (bkz. drivecues.rs)
    f.damage = crate::drivecues::Damage {
        detail: 1,
        repair: f32_or(buf, ix.pit_repair_left, -1.0),
        opt_repair: f32_or(buf, ix.pit_opt_repair_left, -1.0),
        ..Default::default()
    };
    f.tyres_out = -1;
    // Hibrit: değişkenler araca özeldir; batarya değişkeni yoksa araçta hibrit yok sayılır
    let hy = &mut f.hybrid;
    hy.has = ix.ers_pct.is_some() || ix.ers_j.is_some();
    hy.battery_pct = f32_or(buf, ix.ers_pct, -1.0);
    hy.battery_j = f32_or(buf, ix.ers_j, -1.0);
    hy.lap_deploy_left = f32_or(buf, ix.mguk_lap_deploy_pct, -1.0);
    hy.mguk_ok = ix.power_mguk.is_some();
    hy.mguk_kw = f32_or(buf, ix.power_mguk, 0.0) / 1000.0;
    hy.mguh_ok = ix.power_mguh.is_some();
    hy.mguh_kw = f32_or(buf, ix.power_mguh, 0.0) / 1000.0;
    hy.mode = i32_or(buf, ix.mguk_mode, -1);
    hy.regen_gain = f32_or(buf, ix.mguk_regen_gain, -1.0);
    hy.p2p_count = i32_or(buf, ix.p2p_count, -1);
    hy.p2p_active = bool_of(buf, ix.p2p_status);
    hy.drs = i32_or(buf, ix.drs_status, -1);
    hy.mode_set = 0;
    f.demo_side_cars = None;

    for i in 0..MAX_CARS {
        let c = &mut f.cars[i];
        c.lap = get_f64(buf, ix.c_lap, i).map(|x| x as i32).unwrap_or(-1);
        c.lap_completed = get_f64(buf, ix.c_lap_completed, i)
            .map(|x| x as i32)
            .unwrap_or(-1);
        let old_pct = c.pct;
        c.pct = get_f64(buf, ix.c_pct, i).map(|x| x as f32).unwrap_or(-1.0);
        if c.pct < 0.0 || old_pct < 0.0 || !(dt > 0.004 && dt < 1.0) {
            if c.pct < 0.0 || dt >= 1.0 || dt < 0.0 {
                c.pct_rate = 0.0;
            }
        } else {
            let mut d = c.pct - old_pct;
            if d < -0.5 {
                d += 1.0;
            } else if d > 0.5 {
                d -= 1.0;
            }
            let r = d / dt;
            if (-0.05..0.25).contains(&r) {
                c.pct_rate = c.pct_rate * 0.8 + r * 0.2;
            }
        }
        c.gear = get_f64(buf, ix.c_gear, i).map(|x| x.clamp(-1.0, 12.0) as i8);
        c.position = get_f64(buf, ix.c_position, i)
            .map(|x| x as i32)
            .unwrap_or(0);
        c.class_position = get_f64(buf, ix.c_class_position, i)
            .map(|x| x as i32)
            .unwrap_or(0);
        c.on_pit = get_f64(buf, ix.c_on_pit, i)
            .map(|x| x != 0.0)
            .unwrap_or(false);
        c.est_time = get_f64(buf, ix.c_est_time, i)
            .map(|x| x as f32)
            .unwrap_or(0.0);
        c.last = get_f64(buf, ix.c_last, i).map(|x| x as f32).unwrap_or(-1.0);
        c.best = get_f64(buf, ix.c_best, i).map(|x| x as f32).unwrap_or(-1.0);
        c.surface = get_f64(buf, ix.c_surface, i)
            .map(|x| x as i32)
            .unwrap_or(-1);
        c.f2 = get_f64(buf, ix.c_f2, i).map(|x| x as f32).unwrap_or(0.0);
        c.tire = get_f64(buf, ix.c_tire, i).map(|x| x as i32).unwrap_or(-1);
        c.flags = match ix.c_flags {
            Some(v) if i < v.count => buf
                .get(v.offset + i * 4..v.offset + i * 4 + 4)
                .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
                .unwrap_or(0),
            _ => 0,
        };
    }
}

// ---------------------------------------------------------------------------
// Windows: paylaşımlı belleğe canlı bağlantı
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub use win::LiveSource;

#[cfg(windows)]
mod win {
    use super::*;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Memory::{
        MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, MEMORY_MAPPED_VIEW_ADDRESS,
    };
    use windows_sys::Win32::System::Threading::{OpenEventW, WaitForSingleObject};

    const FILE_MAP_READ: u32 = 0x0004;
    const SYNCHRONIZE: u32 = 0x0010_0000;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub struct LiveSource {
        map: HANDLE,
        view: *const u8,
        event: HANDLE,
        pub index: VarIndex,
        index_vars: i32,
        buf: Vec<u8>,
        last_tick: i32,
    }

    // Tutamaçlar sadece telemetri iş parçacığında kullanılır.
    unsafe impl Send for LiveSource {}

    impl LiveSource {
        pub fn open() -> Option<LiveSource> {
            unsafe {
                let map = OpenFileMappingW(
                    FILE_MAP_READ,
                    0,
                    wide("Local\\IRSDKMemMapFileName").as_ptr(),
                );
                if map.is_null() {
                    return None;
                }
                let view: MEMORY_MAPPED_VIEW_ADDRESS = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
                if view.Value.is_null() {
                    CloseHandle(map);
                    return None;
                }
                let event = OpenEventW(SYNCHRONIZE, 0, wide("Local\\IRSDKDataValidEvent").as_ptr());
                Some(LiveSource {
                    map,
                    view: view.Value as *const u8,
                    event,
                    index: VarIndex::default(),
                    index_vars: -1,
                    buf: Vec::new(),
                    last_tick: -1,
                })
            }
        }

        fn header(&self) -> Option<Header> {
            let s = unsafe { std::slice::from_raw_parts(self.view, HEADER_SIZE) };
            Header::parse(s)
        }

        /// Yeni veri gelene kadar (en fazla `ms`) bekler.
        pub fn wait(&self, ms: u32) {
            if !self.event.is_null() {
                unsafe { WaitForSingleObject(self.event, ms) };
            } else {
                std::thread::sleep(std::time::Duration::from_millis(ms.min(16) as u64));
            }
        }

        pub fn connected(&self) -> bool {
            self.header().map(|h| h.connected()).unwrap_or(false)
        }

        pub fn session_info_update(&self) -> i32 {
            self.header().map(|h| h.session_info_update).unwrap_or(-1)
        }

        /// Session YAML metnini (ISO-8859-1) okur.
        pub fn session_yaml(&self) -> Option<String> {
            let h = self.header()?;
            if h.session_info_len <= 0 || h.session_info_offset <= 0 {
                return None;
            }
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    self.view.add(h.session_info_offset as usize),
                    h.session_info_len as usize,
                )
            };
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            // iRacing metni UTF-8 gönderir (ör. "Türkiye"); geçerli UTF-8 değilse eski Latin-1 sayılır (her bayt bir kod noktası).
            // Eskiden hep Latin-1 okunduğu için aksanlı harfler ("ü", "é") bozuluyordu.
            Some(super::decode_yaml(&bytes[..end]))
        }

        /// Yeni bir telemetri satırı varsa `frame`'e yazar ve true döner.
        pub fn read(&mut self, frame: &mut Frame) -> bool {
            crate::crashlog::crumb("iracing:read");
            let Some(h) = self.header() else { return false };
            if !h.connected() || h.buf_len <= 0 {
                return false;
            }
            if h.num_vars != self.index_vars {
                let len = h.var_header_offset as usize + h.num_vars as usize * VAR_HEADER_SIZE;
                let mem = unsafe { std::slice::from_raw_parts(self.view, len) };
                self.index = VarIndex::build(mem, &h);
                self.index_vars = h.num_vars;
                // Tanılama (bir kez): canlı veride hangi lastik değişkenleri var (yüzey sıcaklığı canlı geliyor mu)
                {
                    use std::sync::atomic::{AtomicBool, Ordering};
                    static DONE: AtomicBool = AtomicBool::new(false);
                    if !DONE.swap(true, Ordering::Relaxed) {
                        let lf: Vec<&str> = self
                            .index
                            .tire_vars
                            .iter()
                            .filter(|n| n.starts_with("LF"))
                            .map(|n| n.as_str())
                            .collect();
                        let surf = self.index.tire_surf[0][1].is_some();
                        crate::crashlog::note(&format!(
                            "lastik: canlı değişkenler [{}], yüzey sıcaklığı {}",
                            lf.join(", "),
                            if surf { "VAR (canlı)" } else { "yok (yalnızca pit ölçümü)" }
                        ));
                    }
                }
            }
            for _ in 0..2 {
                let h = match self.header() {
                    Some(h) => h,
                    None => return false,
                };
                let bi = h.latest_buf();
                let (tick, off) = h.bufs[bi];
                if tick == self.last_tick {
                    return false;
                }
                let len = h.buf_len as usize;
                self.buf.resize(len, 0);
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        self.view.add(off as usize),
                        self.buf.as_mut_ptr(),
                        len,
                    );
                }
                // Kopyalarken iRacing aynı tamponu yeniden yazdıysa tekrar dene.
                let h2 = match self.header() {
                    Some(h) => h,
                    None => return false,
                };
                if h2.bufs[bi].0 == tick {
                    self.last_tick = tick;
                    extract_frame(&self.index, &self.buf, tick, frame);
                    return true;
                }
            }
            false
        }
    }

    impl Drop for LiveSource {
        fn drop(&mut self) {
            unsafe {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.view as *mut _,
                });
                CloseHandle(self.map);
                if !self.event.is_null() {
                    CloseHandle(self.event);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_i32(b: &mut [u8], off: usize, v: i32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn var(b: &mut Vec<u8>, base: usize, i: usize, name: &str, ty: i32, off: i32, count: i32) {
        let o = base + i * VAR_HEADER_SIZE;
        put_i32(b, o, ty);
        put_i32(b, o + 4, off);
        put_i32(b, o + 8, count);
        b[o + 16..o + 16 + name.len()].copy_from_slice(name.as_bytes());
    }

    #[test]
    fn parses_header_vars_and_frame() {
        let mut mem = vec![0u8; 4096];
        let var_base = 200;
        let buf_off = 1000;
        put_i32(&mut mem, 4, 1); // connected
        put_i32(&mut mem, 24, 4); // numVars
        put_i32(&mut mem, 28, var_base as i32);
        put_i32(&mut mem, 32, 2); // numBuf
        put_i32(&mut mem, 36, 600); // bufLen
        put_i32(&mut mem, 48, 10); // buf0 tick
        put_i32(&mut mem, 52, 3000);
        put_i32(&mut mem, 64, 11); // buf1 tick (en yeni)
        put_i32(&mut mem, 68, buf_off as i32);
        var(&mut mem, var_base, 0, "Speed", T_FLOAT as i32, 0, 1);
        var(&mut mem, var_base, 1, "Gear", T_INT as i32, 4, 1);
        var(&mut mem, var_base, 2, "SessionTime", T_DOUBLE as i32, 8, 1);
        var(
            &mut mem,
            var_base,
            3,
            "CarIdxLapDistPct",
            T_FLOAT as i32,
            16,
            64,
        );
        mem[buf_off..buf_off + 4].copy_from_slice(&42.5f32.to_le_bytes());
        put_i32(&mut mem, buf_off + 4, 3);
        mem[buf_off + 8..buf_off + 16].copy_from_slice(&123.25f64.to_le_bytes());
        mem[buf_off + 16 + 4 * 7..buf_off + 16 + 4 * 8].copy_from_slice(&0.75f32.to_le_bytes());

        let h = Header::parse(&mem).unwrap();
        assert!(h.connected());
        assert_eq!(h.latest_buf(), 1);
        let ix = VarIndex::build(&mem, &h);
        let mut f = Frame::default();
        let buf = &mem[buf_off..buf_off + 600];
        extract_frame(&ix, buf, 11, &mut f);
        assert_eq!(f.speed, 42.5);
        assert_eq!(f.gear, 3);
        assert_eq!(f.session_time, 123.25);
        assert_eq!(f.cars[7].pct, 0.75);
        assert_eq!(f.cars[8].pct, 0.0);
        // Olmayan değişken varsayılan değeri alır
        assert_eq!(f.cars[0].position, 0);
        // Hibrit değişkeni olmayan araç
        assert!(!f.hybrid.has);
        assert_eq!(f.hybrid.drs, -1);
    }
}

#[cfg(test)]
mod yaml_tests {
    use super::decode_yaml;

    #[test]
    fn utf8_names_survive_a_latin1_byte_elsewhere() {
        let mut b = "UserName: Yunus Şimşek\nTeamName: Caf".as_bytes().to_vec();
        b.push(0xe9); // Latin-1 "é"
        b.extend_from_slice("\nClub: Türkiye".as_bytes());
        let s = decode_yaml(&b);
        assert!(s.contains("Yunus Şimşek"));
        assert!(s.contains("Café"));
        assert!(s.contains("Türkiye"));
        assert_eq!(decode_yaml("düz".as_bytes()), "düz");
    }
}
