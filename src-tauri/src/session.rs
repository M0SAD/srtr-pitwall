#![cfg_attr(not(windows), allow(dead_code))]
//! iRacing session YAML'ı için hafif, hataya dayanıklı ayrıştırıcı.
//!
//! iRacing'in YAML çıktısı her zaman geçerli YAML değildir (tırnaksız özel karakterli
//! takım/sürücü adları vb.). Tam bir YAML kütüphanesi yerine ihtiyacımız olan alanları
//! satır satır okuyoruz: hem hızlı hem de bozuk girdide çökmez.

use crate::model::{Driver, SessionData, SessionEntry, MAX_CARS};

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn clean(v: &str) -> &str {
    let v = v.trim();
    v.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(v)
}

fn split_kv(s: &str) -> Option<(&str, &str)> {
    let i = s.find(':')?;
    Some((s[..i].trim(), clean(&s[i + 1..])))
}

fn num_prefix(v: &str) -> Option<f64> {
    // "6.93 km", "1800.0000 sec", "32.5 C" -> baştaki sayı
    let end = v
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
        .unwrap_or(v.len());
    v[..end].parse().ok()
}

fn color(v: &str) -> String {
    // 0xffda59 -> #ffda59
    let hex = v.trim_start_matches("0x").trim_start_matches("0X");
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        format!("#{}", hex.to_ascii_lowercase())
    } else {
        String::new()
    }
}

#[derive(PartialEq, Clone, Copy)]
enum List {
    None,
    Drivers,
    Sessions,
    Tires,
    Cams,
}

/// QualifyResultsInfo › Results: (Position, CarIdx), sıraya göre. Resmi yarışlarda sıralama ayrı bir oturumda yapılır;
/// yarışın grid'i buradadır (oturum listesinde sıralama oturumu olmayabilir).
fn qualify_grid(yaml: &str) -> Vec<(i32, i32)> {
    let mut out: Vec<(i32, i32)> = Vec::new();
    let mut inside = false;
    let mut cur: Option<(i32, i32)> = None;
    for raw in yaml.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let ind = line.len() - line.trim_start().len();
        if ind == 0 {
            inside = line.trim_end() == "QualifyResultsInfo:";
            continue;
        }
        if !inside {
            continue;
        }
        let mut body = line.trim();
        if let Some(rest) = body.strip_prefix("- ") {
            if let Some(c) = cur.take() {
                out.push(c);
            }
            cur = Some((-1, -1));
            body = rest.trim();
        }
        let Some((k, v)) = body.split_once(':') else { continue };
        let v = v.trim();
        if let Some(c) = cur.as_mut() {
            match k.trim() {
                "Position" => c.0 = v.parse().unwrap_or(-1),
                "CarIdx" => c.1 = v.parse().unwrap_or(-1),
                _ => {}
            }
        }
    }
    if let Some(c) = cur.take() {
        out.push(c);
    }
    out.retain(|c| c.0 >= 0 && (0..MAX_CARS as i32).contains(&c.1));
    out.sort_by_key(|c| c.0);
    out
}

pub fn parse(yaml: &str) -> SessionData {
    let mut sd = SessionData {
        drivers: vec![None; MAX_CARS],
        player_idx: -1,
        max_fuel_pct: 1.0,
        ..Default::default()
    };
    let mut section = "";
    let mut list = List::None;
    let mut dash_col = usize::MAX;
    let mut cur_driver: Option<Driver> = None;
    let mut cur_sess: Option<SessionEntry> = None;
    let mut cur_tire: Option<(i32, String)> = None;
    // Oturum öğesinin içindeki ResultsPositions listesi okunuyor mu
    let mut in_results = false;

    let flush_driver = |d: Option<Driver>, sd: &mut SessionData| {
        if let Some(d) = d {
            let i = d.car_idx;
            if (0..MAX_CARS as i32).contains(&i) {
                sd.drivers[i as usize] = Some(d);
            }
        }
    };

    for raw in yaml.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim() == "---" || line.trim() == "..." {
            continue;
        }
        let ind = indent(line);
        let body = &line[ind..];

        // Üst düzey bölüm başlığı
        if ind == 0 && !body.starts_with('-') {
            flush_driver(cur_driver.take(), &mut sd);
            if let Some(s) = cur_sess.take() {
                sd.sessions.push(s);
            }
            if let Some(t) = cur_tire.take() {
                sd.tire_types.push(t);
            }
            list = List::None;
            section = if body.ends_with(':') {
                &body[..body.len() - 1]
            } else {
                ""
            };
            if section.is_empty() {
                if let Some((k, _)) = split_kv(body) {
                    section = k;
                }
            }
            continue;
        }

        // Liste başlangıcı anahtarları
        if !body.starts_with('-') {
            if let Some((k, v)) = split_kv(body) {
                if v.is_empty() {
                    if section == "DriverInfo" && k == "Drivers" {
                        flush_driver(cur_driver.take(), &mut sd);
                        list = List::Drivers;
                        dash_col = usize::MAX;
                        continue;
                    }
                    if section == "DriverInfo" && k == "DriverTires" {
                        flush_driver(cur_driver.take(), &mut sd);
                        list = List::Tires;
                        dash_col = usize::MAX;
                        continue;
                    }
                    if section == "CameraInfo" && k == "Groups" {
                        flush_driver(cur_driver.take(), &mut sd);
                        list = List::Cams;
                        dash_col = usize::MAX;
                        continue;
                    }
                    if section == "SessionInfo" && k == "Sessions" {
                        list = List::Sessions;
                        dash_col = usize::MAX;
                        continue;
                    }
                }
            }
        }

        // Liste öğesi mi?
        let (is_item, kv_text, kv_col) = if let Some(rest) = body.strip_prefix("- ") {
            (true, rest, ind + 2)
        } else {
            (false, body, ind)
        };

        if list != List::None {
            if is_item && dash_col == usize::MAX {
                dash_col = ind;
            }
            if is_item && ind == dash_col {
                match list {
                    List::Drivers => {
                        flush_driver(cur_driver.take(), &mut sd);
                        cur_driver = Some(Driver {
                            car_idx: -1,
                            ..Default::default()
                        });
                    }
                    List::Sessions => {
                        if let Some(s) = cur_sess.take() {
                            sd.sessions.push(s);
                        }
                        cur_sess = Some(SessionEntry::default());
                        in_results = false;
                    }
                    List::Tires => {
                        if let Some(t) = cur_tire.take() {
                            sd.tire_types.push(t);
                        }
                        cur_tire = Some((-1, String::new()));
                    }
                    List::Cams => sd.cam_groups.push((-1, String::new())),
                    List::None => {}
                }
            } else if dash_col != usize::MAX && kv_col < dash_col + 2 && ind <= dash_col {
                // Listeden çıkıldı (aynı bölümde başka bir anahtar)
                flush_driver(cur_driver.take(), &mut sd);
                if let Some(s) = cur_sess.take() {
                    sd.sessions.push(s);
                }
                if let Some(t) = cur_tire.take() {
                    sd.tire_types.push(t);
                }
                list = List::None;
            }

            // Oturumun sonuç listesi (ResultsPositions): her araç için en iyi ve son tur.
            // iRacing'in CarIdxBestLapTime değeri bazı araçlar için boş kalabilir (oturuma sonradan girmek,
            // izleme menzili); sıralama overlay'leri eksik süreleri buradan tamamlar.
            if list == List::Sessions
                && dash_col != usize::MAX
                && in_results
                && kv_col >= dash_col + 4
            {
                if let Some(s) = cur_sess.as_mut() {
                    if is_item && ind == dash_col + 2 {
                        s.results.push((-1, -1.0, -1.0));
                    }
                    if kv_col == dash_col + 4 {
                        if let (Some((k, v)), Some(r)) = (split_kv(kv_text), s.results.last_mut()) {
                            match k {
                                "CarIdx" => r.0 = v.parse().unwrap_or(-1),
                                "FastestTime" => r.1 = num_prefix(v).unwrap_or(-1.0) as f32,
                                "LastTime" => r.2 = num_prefix(v).unwrap_or(-1.0) as f32,
                                _ => {}
                            }
                        }
                    }
                }
                continue;
            }

            // Sadece öğenin doğrudan alanlarını al (iç içe listeleri atla)
            if list != List::None && dash_col != usize::MAX && kv_col == dash_col + 2 {
                if let Some((k, v)) = split_kv(kv_text) {
                    match list {
                        List::Drivers => {
                            if let Some(d) = cur_driver.as_mut() {
                                // Tanılama: iRacing'in ülke / bayrak için gönderdiği alanların adı ve örnek değeri bir kez günlüğe yazılır
                                if k.contains("Flair")
                                    || k.contains("Club")
                                    || k.contains("Country")
                                {
                                    note_flair_key(k, v);
                                }
                                match k {
                                    "CarIdx" => d.car_idx = v.parse().unwrap_or(-1),
                                    "UserName" => d.name = v.to_string(),
                                    "UserID" => d.user_id = v.parse().unwrap_or(0),
                                    "AbbrevName" => d.abbrev = v.to_string(),
                                    "CarNumber" => d.car_number = v.to_string(),
                                    "CarClassID" => d.class_id = v.parse().unwrap_or(0),
                                    "CarClassShortName" => d.class_name = v.to_string(),
                                    "CarClassColor" => d.class_color = color(v),
                                    "CarClassEstLapTime" => {
                                        d.class_est_lap = num_prefix(v).unwrap_or(0.0) as f32
                                    }
                                    "IRating" => d.irating = v.parse().unwrap_or(0),
                                    "LicString" => d.license = v.to_string(),
                                    "LicColor" => d.lic_color = color(v),
                                    "CarScreenNameShort" => d.car_name = v.to_string(),
                                    "CarPath" => d.car_path = v.to_string(),
                                    "CarID" => d.car_id = v.parse().unwrap_or(0),
                                    "FlairShortName" => {
                                        if !v.trim().is_empty() {
                                            d.flair = v.to_string();
                                        }
                                    }
                                    // Kısa kod gelmezse ülke adı kullanılır (arayüz adı bayrağa çevirir)
                                    "FlairName" => {
                                        // "-none-": sürücü ülke seçmemiş
                                        if d.flair.is_empty() && v.trim().starts_with('-') {
                                            // Ülke seçilmemiş: arayüz bayrak yerine küre simgesi gösterir
                                            d.flair = "NONE".to_string();
                                        } else if (d.flair.is_empty() || d.flair == "NONE")
                                            && !v.trim().is_empty()
                                        {
                                            // iRacing ülkeyi adıyla gönderir ("Turkey"): bilinen adlar iki harfli koda çevrilir
                                            d.flair = flair_code(v)
                                                .map(str::to_string)
                                                .unwrap_or_else(|| v.trim().to_string());
                                        }
                                    }
                                    // Eski oturum bilgisi: ülke "kulüp" adıyla gelir; yalnızca bir ülke adıysa kullanılır
                                    "ClubName" => {
                                        if d.flair.is_empty() {
                                            if let Some(c) = flair_code(v) {
                                                d.flair = c.to_string();
                                            }
                                        }
                                    }
                                    "TeamName" => d.team_name = v.to_string(),
                                    "IsSpectator" => d.is_spectator = v == "1",
                                    "CarIsPaceCar" => d.is_pace_car = v == "1",
                                    "CarIsAI" => d.is_ai = v == "1",
                                    _ => {}
                                }
                            }
                        }
                        List::Sessions => {
                            if let Some(s) = cur_sess.as_mut() {
                                in_results = k == "ResultsPositions";
                                match k {
                                    "SessionNum" => s.num = v.parse().unwrap_or(0),
                                    "SessionType" => s.kind = v.to_string(),
                                    "SessionLaps" => s.laps = v.parse().ok(),
                                    "SessionTime" => s.time = num_prefix(v),
                                    _ => {}
                                }
                            }
                        }
                        List::Tires => {
                            if let Some(t) = cur_tire.as_mut() {
                                match k {
                                    "TireIndex" => t.0 = v.parse().unwrap_or(-1),
                                    "TireCompoundType" => t.1 = v.to_string(),
                                    _ => {}
                                }
                            }
                        }
                        List::Cams => {
                            if let Some(g) = sd.cam_groups.last_mut() {
                                match k {
                                    "GroupNum" => g.0 = v.parse().unwrap_or(-1),
                                    "GroupName" => g.1 = v.to_string(),
                                    _ => {}
                                }
                            }
                        }
                        List::None => {}
                    }
                }
                continue;
            }
            if list != List::None {
                continue;
            }
        }

        // Bölüm içi düz anahtarlar
        if ind > 0 && !is_item {
            if let Some((k, v)) = split_kv(body) {
                match (section, k) {
                    ("WeekendInfo", "TrackDisplayName") => sd.track_name = v.to_string(),
                    ("WeekendInfo", "TrackConfigName") => sd.track_config = v.to_string(),
                    ("SplitTimeInfo", "SectorStartPct") => {
                        sd.sector_starts.push(num_prefix(v).unwrap_or(0.0) as f32)
                    }
                    ("WeekendInfo", "TrackLength") => {
                        sd.track_length_km = num_prefix(v).unwrap_or(0.0) as f32
                    }
                    ("DriverInfo", "DriverCarIdx") => sd.player_idx = v.parse().unwrap_or(-1),
                    ("DriverInfo", "DriverUserID") => sd.player_user_id = v.parse().unwrap_or(0),
                    ("DriverInfo", "DriverSetupLoadTypeName") => {
                        sd.setup_type = v.trim().to_string()
                    }
                    ("DriverInfo", "DriverCarFuelMaxLtr") => {
                        sd.fuel_max_ltr = num_prefix(v).unwrap_or(0.0) as f32
                    }
                    ("DriverInfo", "DriverCarMaxFuelPct") => {
                        sd.max_fuel_pct = num_prefix(v).unwrap_or(1.0) as f32
                    }
                    ("DriverInfo", "DriverCarRedLine") => {
                        sd.redline = num_prefix(v).unwrap_or(0.0) as f32
                    }
                    ("DriverInfo", "DriverCarSLShiftRPM") => {
                        sd.shift_rpm = num_prefix(v).unwrap_or(0.0) as f32
                    }
                    ("DriverInfo", "DriverCarSLFirstRPM") => {
                        sd.sl_first = num_prefix(v).unwrap_or(0.0) as f32
                    }
                    ("DriverInfo", "DriverCarSLLastRPM") => {
                        sd.sl_last = num_prefix(v).unwrap_or(0.0) as f32
                    }
                    ("DriverInfo", "DriverCarSLBlinkRPM") => {
                        sd.sl_blink = num_prefix(v).unwrap_or(0.0) as f32
                    }
                    ("WeekendInfo", "TrackPitSpeedLimit") => {
                        let n = num_prefix(v).unwrap_or(0.0) as f32;
                        sd.pit_limit_kph = if v.contains("mph") { n * 1.609_344 } else { n };
                    }
                    ("WeekendInfo", "IncidentLimit") => sd.incident_limit = v.parse().unwrap_or(0),
                    ("WeekendInfo", "LeagueID") => sd.league_id = v.parse().unwrap_or(0),
                    ("WeekendInfo", "TrackID") => sd.track_id = v.parse().unwrap_or(0),
                    ("WeekendInfo", "SeriesID") => sd.series_id = v.parse().unwrap_or(0),
                    ("WeekendInfo", "Category") => sd.category = v.to_string(),
                    ("WeekendInfo", "SimMode") => sd.sim_mode = v.to_ascii_lowercase(),
                    ("WeekendInfo", "SubSessionID") => sd.sub_session_id = v.parse().unwrap_or(0),
                    ("DriverInfo", "DriverSetupName") => sd.setup_name = v.trim().to_string(),
                    ("DriverInfo", "DriverSetupIsModified") => sd.setup_modified = v.trim() == "1",
                    ("DriverInfo", "DriverCarEstLapTime") => {
                        sd.est_lap_time = num_prefix(v).unwrap_or(0.0) as f32
                    }
                    _ => {}
                }
            }
        }
    }
    flush_driver(cur_driver.take(), &mut sd);
    if let Some(s) = cur_sess.take() {
        sd.sessions.push(s);
    }
    if let Some(t) = cur_tire.take() {
        sd.tire_types.push(t);
    }
    sd.tire_types.retain(|(i, _)| *i >= 0);
    sd.qualify_grid = qualify_grid(yaml);
    fill_class_names(&mut sd);
    sd
}

/// Sınıf adı boş gelen sınıflara ad: bazı serilerde iRacing CarClassShortName'i boş gönderiyor ve tablolarda yalnızca
/// "Sınıf" yazıyordu. Sınıftaki tüm araçların adında ortak bir model / kategori sözcüğü varsa o (ör. "BMW M4 GT3",
/// "Porsche 911 GT3 R" → "GT3"), yoksa sınıfta en çok kullanılan araç adı (tek modelli sınıfta modelin adı).
pub fn fill_class_names(sd: &mut SessionData) {
    let mut ids: Vec<i32> = Vec::new();
    for d in sd.drivers.iter().flatten() {
        if d.class_name.trim().is_empty() && !d.is_pace_car && !ids.contains(&d.class_id) {
            ids.push(d.class_id);
        }
    }
    for id in ids {
        let cars: Vec<String> = sd
            .drivers
            .iter()
            .flatten()
            .filter(|d| d.class_id == id && !d.is_pace_car && !d.car_name.trim().is_empty())
            .map(|d| d.car_name.trim().to_string())
            .collect();
        let Some(name) = class_name_from_cars(&cars) else { continue };
        for d in sd.drivers.iter_mut().flatten() {
            if d.class_id == id && d.class_name.trim().is_empty() {
                d.class_name = name.clone();
            }
        }
    }
}

pub fn class_name_from_cars(cars: &[String]) -> Option<String> {
    if cars.is_empty() {
        return None;
    }
    let toks = |s: &str| -> Vec<String> {
        s.split(|c: char| c.is_whitespace() || c == '-' || c == '/' || c == '(' || c == ')')
            .filter(|t| !t.is_empty())
            .map(|t| t.to_string())
            .collect()
    };
    let mut distinct: Vec<&String> = Vec::new();
    for c in cars {
        if !distinct.contains(&c) {
            distinct.push(c);
        }
    }
    if distinct.len() > 1 {
        // Tüm modellerde geçen, rakam ya da büyük harf içeren sözcük (yıl değil): GT3, GT4, LMP2, TCR, GTP…
        let first = toks(distinct[0]);
        let common = first.iter().find(|t| {
            let is_year = t.len() == 4 && t.chars().all(|c| c.is_ascii_digit());
            let kind = t.len() >= 2 && !is_year && t.chars().any(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
                && t.chars().filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit()).count() >= 2;
            kind && distinct.iter().all(|c| toks(c).iter().any(|x| x.eq_ignore_ascii_case(t)))
        });
        if let Some(t) = common {
            return Some(t.to_uppercase());
        }
    }
    // En çok kullanılan araç
    let mut best = (cars[0].clone(), 0);
    for c in &distinct {
        let n = cars.iter().filter(|x| x == c).count();
        if n > best.1 {
            best = ((*c).clone(), n);
        }
    }
    Some(best.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_names_from_cars_when_missing() {
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(class_name_from_cars(&v(&["BMW M4 GT3 EVO", "Mercedes-AMG GT3 2020", "Porsche 911 GT3 R (992)"])).as_deref(), Some("GT3"));
        assert_eq!(class_name_from_cars(&v(&["Toyota GR86", "Toyota GR86"])).as_deref(), Some("Toyota GR86"));
        assert_eq!(class_name_from_cars(&v(&["Honda Civic Type R", "Hyundai Elantra N TC", "Honda Civic Type R"])).as_deref(), Some("Honda Civic Type R"));
        assert_eq!(class_name_from_cars(&[]), None);
    }

    const SAMPLE: &str = "---
WeekendInfo:
 TrackName: spa 2024 up
 TrackDisplayName: Circuit de Spa-Francorchamps
 TrackConfigName: Grand Prix Pits
 TrackLength: 6.93 km
 TrackID: 163
 Category: Road
 WeekendOptions:
  IncidentLimit: 25
SessionInfo:
 Sessions:
 - SessionNum: 0
   SessionLaps: unlimited
   SessionTime: 600.0000 sec
   SessionType: Practice
   ResultsPositions:
   - Position: 1
     CarIdx: 3
     FastestTime: 137.1250
     LastTime: 138.5000
   - Position: 2
     CarIdx: 1
     FastestTime: -1.0000
     LastTime: -1.0000
   ResultsFastestLap:
   - CarIdx: 3
     FastestLap: 4
     FastestTime: 137.1250
 - SessionNum: 2
   SessionLaps: 25
   SessionTime: unlimited
   SessionType: Race
DriverInfo:
 DriverCarIdx: 1
 DriverCarFuelMaxLtr: 120.000
 DriverCarRedLine: 7500.000
 DriverCarSLShiftRPM: 7200.000
 DriverTires:
 - TireIndex: 0
   TireCompoundType: \"Hard\"
 - TireIndex: 1
   TireCompoundType: \"Wet\"
 Drivers:
 - CarIdx: 0
   UserName: Pace Car
   CarIsPaceCar: 1
 - CarIdx: 1
   UserName: Erkin Azcan
   CarNumber: \"7\"
   CarClassID: 4029
   CarClassShortName: GT3 Class
   CarPath: porsche992rgt3
   FlairID: 228
   FlairName: Turkey
   CarClassColor: 0xFFDA59
   CarClassEstLapTime: 137.4561
   IRating: 2450
   LicString: A 3.45
   LicColor: 0x0153db
   TeamName: Team: with colon
 - CarIdx: 3
   UserName: Other Driver
   CarNumber: 44
   IRating: 1800
SplitTimeInfo:
 Sectors:
 - SectorNum: 0
";

    #[test]
    fn parses_qualify_grid() {
        let y = "WeekendInfo:\n TrackName: x\nQualifyResultsInfo:\n Results:\n - Position: 1\n   ClassPosition: 1\n   CarIdx: 7\n   FastestTime: 90.1\n - Position: 0\n   ClassPosition: 0\n   CarIdx: 3\n   FastestTime: 89.9\nSessionInfo:\n Sessions:\n - SessionNum: 0\n   SessionType: Race\n";
        assert_eq!(qualify_grid(y), vec![(0, 3), (1, 7)]);
        assert!(qualify_grid("QualifyResultsInfo: null\n").is_empty());
    }

    #[test]
    fn parses_camera_groups() {
        let y = "WeekendInfo:\n TrackLength: 3.00 km\nCameraInfo:\n Groups:\n - GroupNum: 1\n   GroupName: Nose\n   Cameras:\n   - CameraNum: 1\n     CameraName: CamNose\n - GroupNum: 10\n   GroupName: TV Mixed\n   IsScenic: false\n   Cameras:\n   - CameraNum: 1\n     CameraName: CamTV1\nRadioInfo:\n SelectedRadioNum: 0\n";
        let s = parse(y);
        assert_eq!(
            s.cam_groups,
            vec![(1, "Nose".to_string()), (10, "TV Mixed".to_string())]
        );
    }

    #[test]
    fn parses_sample() {
        let sd = parse(SAMPLE);
        assert_eq!(sd.track_name, "Circuit de Spa-Francorchamps");
        assert!((sd.track_length_km - 6.93).abs() < 1e-4);
        assert_eq!(sd.player_idx, 1);
        assert_eq!(sd.fuel_max_ltr, 120.0);
        assert_eq!(sd.shift_rpm, 7200.0);
        assert_eq!(sd.sessions.len(), 2);
        assert_eq!(sd.sessions[0].kind, "Practice");
        assert_eq!(sd.sessions[0].time, Some(600.0));
        assert_eq!(
            sd.sessions[0].results,
            vec![(3, 137.125, 138.5), (1, -1.0, -1.0)]
        );
        assert!(sd.sessions[1].results.is_empty());
        assert_eq!(sd.sessions[1].laps, Some(25));
        assert!(sd.is_race(2));
        let me = sd.driver(1).unwrap();
        assert_eq!(me.name, "Erkin Azcan");
        assert_eq!(me.car_number, "7");
        assert_eq!(me.class_color, "#ffda59");
        assert_eq!(me.irating, 2450);
        assert_eq!(me.team_name, "Team: with colon");
        assert_eq!(me.car_path, "porsche992rgt3");
        assert_eq!(me.flair, "TR");
        assert_eq!(sd.incident_limit, 25);
        assert_eq!(sd.track_id, 163);
        assert_eq!(sd.category, "Road");
        assert!(sd.driver(0).unwrap().is_pace_car);
        assert_eq!(sd.driver(3).unwrap().name, "Other Driver");
        // İç içe ResultsPositions içindeki CarIdx sürücü oluşturmamalı
        assert!(sd.driver(2).is_none());
        assert_eq!(
            sd.tire_types,
            vec![(0, "Hard".to_string()), (1, "Wet".to_string())]
        );
        // Tek kuru hamur: "Hard" yerine kuru (D); 1 = yağmur
        let mut c = crate::model::CarState {
            tire: 0,
            ..Default::default()
        };
        assert_eq!(crate::model::tire_kind(&c, &sd, true), b'D');
        c.tire = 1;
        assert_eq!(crate::model::tire_kind(&c, &sd, true), b'W');
        c.tire = -1;
        assert_eq!(crate::model::tire_kind(&c, &sd, true), 0);
        c.tire_kind = b'S';
        assert_eq!(crate::model::tire_kind(&c, &sd, false), b'S');
    }
}

/// iRacing ülke adı ("FlairName", İngilizce) → bayrak kodu (ISO 3166-1 alpha-2; Birleşik Krallık ülkeleri "GB-ENG" vb.).
/// Listede olmayan ad olduğu gibi bırakılır: arayüz daha geniş bir ad listesiyle yeniden dener.
pub fn flair_code(name: &str) -> Option<&'static str> {
    let n = name.trim().to_lowercase();
    // Latin-1 olarak okunmuş UTF-8 ("TÃ¼rkiye") de tanınsın
    if n.starts_with('t') && n.ends_with("rkiye") {
        return Some("TR");
    }
    Some(match n.as_str() {
        "turkey" => "TR",
        "türkiye" => "TR",
        "turkiye" => "TR",
        "germany" => "DE",
        "united kingdom" => "GB",
        "great britain" => "GB",
        "england" => "GB-ENG",
        "scotland" => "GB-SCT",
        "wales" => "GB-WLS",
        "northern ireland" => "GB-NIR",
        "united states" => "US",
        "united states of america" => "US",
        "usa" => "US",
        "italy" => "IT",
        "spain" => "ES",
        "france" => "FR",
        "netherlands" => "NL",
        "brazil" => "BR",
        "portugal" => "PT",
        "sweden" => "SE",
        "finland" => "FI",
        "poland" => "PL",
        "belgium" => "BE",
        "austria" => "AT",
        "canada" => "CA",
        "australia" => "AU",
        "japan" => "JP",
        "denmark" => "DK",
        "norway" => "NO",
        "switzerland" => "CH",
        "czech republic" => "CZ",
        "czechia" => "CZ",
        "argentina" => "AR",
        "mexico" => "MX",
        "ireland" => "IE",
        "new zealand" => "NZ",
        "russia" => "RU",
        "russian federation" => "RU",
        "ukraine" => "UA",
        "hungary" => "HU",
        "romania" => "RO",
        "bulgaria" => "BG",
        "greece" => "GR",
        "croatia" => "HR",
        "slovenia" => "SI",
        "slovakia" => "SK",
        "serbia" => "RS",
        "estonia" => "EE",
        "latvia" => "LV",
        "lithuania" => "LT",
        "luxembourg" => "LU",
        "iceland" => "IS",
        "china" => "CN",
        "south korea" => "KR",
        "korea" => "KR",
        "india" => "IN",
        "indonesia" => "ID",
        "malaysia" => "MY",
        "singapore" => "SG",
        "thailand" => "TH",
        "philippines" => "PH",
        "south africa" => "ZA",
        "chile" => "CL",
        "colombia" => "CO",
        "peru" => "PE",
        "uruguay" => "UY",
        "venezuela" => "VE",
        "israel" => "IL",
        "saudi arabia" => "SA",
        "united arab emirates" => "AE",
        "azerbaijan" => "AZ",
        "georgia" => "GE",
        "kazakhstan" => "KZ",
        "egypt" => "EG",
        "morocco" => "MA",
        "cyprus" => "CY",
        "malta" => "MT",
        "bosnia and herzegovina" => "BA",
        "north macedonia" => "MK",
        "albania" => "AL",
        "montenegro" => "ME",
        "belarus" => "BY",
        "taiwan" => "TW",
        "hong kong" => "HK",
        "vietnam" => "VN",
        "pakistan" => "PK",
        "qatar" => "QA",
        "kuwait" => "KW",
        "bahrain" => "BH",
        "ecuador" => "EC",
        "paraguay" => "PY",
        "bolivia" => "BO",
        "costa rica" => "CR",
        "panama" => "PA",
        "puerto rico" => "PR",
        "dominican republic" => "DO",
        "guatemala" => "GT",
        "moldova" => "MD",
        "armenia" => "AM",
        "monaco" => "MC",
        "andorra" => "AD",
        "liechtenstein" => "LI",
        "san marino" => "SM",
        "tunisia" => "TN",
        "algeria" => "DZ",
        "nigeria" => "NG",
        "kenya" => "KE",
        "iran" => "IR",
        "iraq" => "IQ",
        "jordan" => "JO",
        "lebanon" => "LB",
        "oman" => "OM",
        "sri lanka" => "LK",
        "bangladesh" => "BD",
        "nepal" => "NP",
        "kosovo" => "XK",
        "el salvador" => "SV",
        "honduras" => "HN",
        "nicaragua" => "NI",
        "cuba" => "CU",
        "jamaica" => "JM",
        "trinidad and tobago" => "TT",
        _ => return None,
    })
}

/// Ülke / bayrakla ilgili her alan adı ilk görüldüğünde örnek değeriyle crash.log'a yazılır (bayrak sorunlarını
/// uzaktan teşhis etmek için; oturum başına değil, uygulama açıkken alan başına bir kez).
fn note_flair_key(k: &str, v: &str) {
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    if v.trim().is_empty() {
        return;
    }
    let Ok(mut seen) = SEEN.get_or_init(|| Mutex::new(Vec::new())).lock() else {
        return;
    };
    if seen.iter().any(|x| x == k) || seen.len() >= 12 {
        return;
    }
    seen.push(k.to_string());
    let sample: String = v.chars().take(40).collect();
    crate::crashlog::note(&format!(
        "bayrak-alani {k} = {sample} -> {}",
        flair_code(v).unwrap_or("?")
    ));
}

/// iRacing: canlı veride en iyi / son turu boş görünen araçlar oturum sonuçlarından tamamlanır.
/// Sonuçlardaki en iyi tur daha hızlıysa (oturuma sonradan girildi) o kullanılır.
pub fn fill_lap_times(f: &mut crate::model::Frame, sd: &SessionData) {
    let Some(s) = sd.session(f.session_num) else {
        return;
    };
    for &(idx, best, last) in &s.results {
        if !(0..MAX_CARS as i32).contains(&idx) {
            continue;
        }
        let c = &mut f.cars[idx as usize];
        if best > 0.0 && (c.best <= 0.0 || best < c.best - 0.0005) {
            c.best = best;
        }
        if last > 0.0 && c.last <= 0.0 {
            c.last = last;
        }
    }
}
