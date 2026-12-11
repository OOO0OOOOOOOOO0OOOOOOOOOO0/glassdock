//! Icônes de macosicons.com via leur API officielle.
//!
//! Règles de l'API (https://macosicons.com/developers/terms) respectées ici :
//! - chaque utilisateur met SA clé dans settings.json (aucune clé partagée dans l'appli) ;
//! - cache local de 30 jours maximum, pas de copie du catalogue ni d'icônes dans le dépôt ;
//! - attribution : le créateur (champ `credit`) et macOSicons.com sont affichés dans l'infobulle.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Serialize, Deserialize, Clone)]
pub struct MacIcon {
    /// Fichier PNG local, ou None si l'API n'a rien trouvé.
    pub file: Option<String>,
    pub app_name: String,
    pub credit: String,
    pub credit_url: String,
    pub fetched: u64,
}

struct Ctx {
    dir: PathBuf,
    key: String,
    monthly_limit: u32,
    agent: ureq::Agent,
}

#[derive(Serialize, Deserialize, Default)]
struct Usage {
    month: String,
    count: u32,
}

static CTX: OnceLock<Ctx> = OnceLock::new();
static INDEX: Mutex<Option<HashMap<String, MacIcon>>> = Mutex::new(None);
static QUEUE: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static BLOCKED: AtomicBool = AtomicBool::new(false);
static REQUESTS: AtomicU32 = AtomicU32::new(0);
/// Passe à true quand une nouvelle icône est arrivée (le dock se met à jour).
pub static CHANGED: AtomicBool = AtomicBool::new(false);

const API: &str = "https://api.macosicons.com/api/v1/search";
const MAX_AGE: u64 = 30 * 24 * 3600;
/// Garde-fou par lancement, en plus du quota mensuel (`macosicons_monthly_limit`).
const MAX_REQUESTS_PER_RUN: u32 = 30;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn index_path(dir: &PathBuf) -> PathBuf {
    dir.join("index.json")
}

/// "AAAA-MM" courant (UTC), sans dépendance de date.
fn month() -> String {
    let days = (now() / 86_400) as i64;
    // Algorithme "civil_from_days" (H. Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}")
}

/// Compte une requête dans le quota du mois ; false si le quota est atteint.
fn take_quota(ctx: &Ctx) -> bool {
    let p = ctx.dir.join("usage.json");
    let mut u: Usage = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let m = month();
    if u.month != m {
        u = Usage { month: m, count: 0 };
    }
    if u.count >= ctx.monthly_limit {
        return false;
    }
    u.count += 1;
    let _ = std::fs::write(&p, serde_json::to_string(&u).unwrap_or_default());
    true
}

pub fn init(dir: PathBuf, key: &str, monthly_limit: u32) {
    let key = key.trim();
    if key.is_empty() {
        return;
    }
    let _ = std::fs::create_dir_all(&dir);
    let idx: HashMap<String, MacIcon> = std::fs::read_to_string(index_path(&dir))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    // Purge des entrées de plus de 30 jours (et de leurs fichiers).
    let idx: HashMap<String, MacIcon> = idx
        .into_iter()
        .filter(|(_, m)| {
            let fresh = now().saturating_sub(m.fetched) < MAX_AGE;
            if !fresh {
                if let Some(f) = &m.file {
                    let _ = std::fs::remove_file(f);
                }
            }
            fresh
        })
        .collect();
    *INDEX.lock().unwrap() = Some(idx);
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).build())
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent("GlassDock")
        .build()
        .into();
    if CTX.set(Ctx { dir, key: key.to_string(), monthly_limit, agent }).is_ok() {
        std::thread::spawn(worker);
    }
}

pub fn enabled() -> bool {
    CTX.get().is_some()
}

/// Icône en cache pour cette recherche ; sinon la demande est mise en file et None est renvoyé.
pub fn lookup(query: &str) -> Option<MacIcon> {
    CTX.get()?;
    let k = query.trim().to_lowercase();
    if k.is_empty() {
        return None;
    }
    if let Some(m) = INDEX.lock().unwrap().as_ref().and_then(|i| i.get(&k)) {
        if now().saturating_sub(m.fetched) < MAX_AGE {
            return Some(m.clone());
        }
    }
    let mut seen = SEEN.lock().unwrap();
    if seen.get_or_insert_with(HashSet::new).insert(k.clone()) && !BLOCKED.load(Ordering::SeqCst) {
        QUEUE.lock().unwrap().push_back(k);
    }
    None
}

fn worker() {
    let Some(ctx) = CTX.get() else { return };
    loop {
        let next = QUEUE.lock().unwrap().pop_front();
        let Some(q) = next else {
            std::thread::sleep(Duration::from_millis(400));
            continue;
        };
        if BLOCKED.load(Ordering::SeqCst) || REQUESTS.fetch_add(1, Ordering::SeqCst) >= MAX_REQUESTS_PER_RUN {
            continue;
        }
        if !take_quota(ctx) {
            eprintln!("macOSicons : quota mensuel atteint ({}), icônes Windows en attendant.", ctx.monthly_limit);
            BLOCKED.store(true, Ordering::SeqCst);
            continue;
        }
        match fetch(ctx, &q) {
            Ok(icon) => {
                let mut g = INDEX.lock().unwrap();
                let idx = g.get_or_insert_with(HashMap::new);
                idx.insert(q, icon);
                let _ = std::fs::write(index_path(&ctx.dir), serde_json::to_string_pretty(idx).unwrap_or_default());
                CHANGED.store(true, Ordering::SeqCst);
            }
            Err(Fetch::Blocked(code)) => {
                eprintln!("macOSicons : API refusée (HTTP {code}) — clé invalide ou quota atteint.");
                BLOCKED.store(true, Ordering::SeqCst);
            }
            Err(Fetch::Other(e)) => eprintln!("macOSicons : « {q} » : {e}"),
        }
    }
}

enum Fetch {
    Blocked(u16),
    Other(String),
}

fn fetch(ctx: &Ctx, query: &str) -> Result<MacIcon, Fetch> {
    let res = ctx
        .agent
        .post(API)
        .header("x-api-key", &ctx.key)
        .header("Content-Type", "application/json")
        .send_json(serde_json::json!({ "query": query }));
    let mut resp = match res {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(c)) if c == 401 || c == 403 || c == 429 => return Err(Fetch::Blocked(c)),
        Err(e) => return Err(Fetch::Other(e.to_string())),
    };
    let v: serde_json::Value = resp.body_mut().read_json().map_err(|e| Fetch::Other(e.to_string()))?;
    let hits = v["hits"].as_array().cloned().unwrap_or_default();
    // Correspondance exacte du nom en priorité, sinon le premier résultat.
    let hit = hits
        .iter()
        .find(|h| h["appName"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(query)))
        .or(hits.first());
    let empty = MacIcon { file: None, app_name: String::new(), credit: String::new(), credit_url: String::new(), fetched: now() };
    let Some(hit) = hit else { return Ok(empty) };
    let Some(url) = hit["lowResPngUrl"].as_str() else { return Ok(empty) };
    let bytes = ctx
        .agent
        .get(url)
        .call()
        .map_err(|e| Fetch::Other(e.to_string()))?
        .body_mut()
        .read_to_vec()
        .map_err(|e| Fetch::Other(e.to_string()))?;
    if !bytes.starts_with(b"\x89PNG") {
        return Ok(empty);
    }
    let name: String = query.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let file = ctx.dir.join(format!("{name}.png"));
    std::fs::write(&file, &bytes).map_err(|e| Fetch::Other(e.to_string()))?;
    let s = |k: &str| hit[k].as_str().unwrap_or_default().to_string();
    let credit = if s("credit").is_empty() { s("uploadedBy") } else { s("credit") };
    Ok(MacIcon {
        file: Some(file.to_string_lossy().to_string()),
        app_name: s("appName"),
        credit,
        credit_url: s("creditUrl"),
        fetched: now(),
    })
}
