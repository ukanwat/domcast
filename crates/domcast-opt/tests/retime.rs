//! Edits keep a recording's time consistent: at every instant an edit keeps, everything that runs
//! (animations, transitions, media, audio) shows what it showed there before, whatever the edit.
//! The documents are read here as a player reads them (from their JSON), independently of the code
//! under test.

use domcast_format::{DcastArchive, DcastDocument, verify_invariants};
use domcast_opt::{EditOpts, concat, edit};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// A small deterministic generator (xorshift).
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

fn tree() -> Value {
    let els: Vec<Value> = (10..14).map(|id| json!([id, "div", {}, []])).collect();
    json!([1, "#doc", {}, [[2, "html", {}, [[3, "body", {}, els]]]]])
}

fn archive(events: Vec<Value>, duration: u64, audio: Value) -> DcastArchive {
    let mut a = DcastArchive::new(
        serde_json::from_value::<DcastDocument>(json!({
            "v": 1,
            "meta": {"createdAt": "2026-12-21T00:00:00Z", "generator": "t", "title": "t", "url": "https://a.test/",
                     "viewport": {"w": 800, "h": 600, "dpr": 1}, "colorScheme": "light", "durationMs": duration,
                     "pages": [{"t": 0, "url": "https://a.test/", "title": "t", "epoch": 0}]},
            "assets": {}, "audio": audio, "events": events
        }))
        .unwrap(),
    );
    let key = a.add_asset(vec![1, 2, 3], "audio/ogg", None);
    a.doc.audio.iter_mut().for_each(|t| t.asset = key.clone());
    a
}

fn kf(t: u64, epoch: u64, anims: Value, trans: Value) -> Value {
    json!([t, "kf", {"epoch": epoch, "frame": {"url": "https://a.test/", "title": "t", "vp": {"w": 800, "h": 600, "dpr": 1},
        "scroll": [0, 0], "sheets": [], "tree": tree(), "anims": anims, "trans": trans}}])
}

/// A recording as the recorder makes them: state reads that report clocks a little late or a
/// little before they start, keyframes that state what runs, a second document, pauses.
fn recording(seed: u64) -> DcastArchive {
    let mut r = Rng(seed * 7919 + 1);
    let (mut events, mut t, mut epoch) = (Vec::new(), 0u64, 0u64);
    let mut anims: BTreeMap<(u64, &str), (f64, f64)> = BTreeMap::new();
    let mut trans: BTreeMap<(u64, &str), Value> = BTreeMap::new();
    let mut media: Option<(u64, f64, bool, f64)> = None;
    let position = |media: &Option<(u64, f64, bool, f64)>, t: u64| media.map(|(at, ct, p, rate)| (t, if p { ct } else { ct + (t - at) as f64 / 1000.0 * rate }, p, rate));
    let sample = |k: &str, epoch: u64, m: (u64, f64, bool, f64)| json!([m.0, "media", {"epoch": epoch, "id": 13, "k": k, "ct": m.1, "p": m.2, "r": m.3}]);
    for step in 0..60 {
        let running = |trans: &BTreeMap<(u64, &str), Value>, t: u64| -> Vec<Value> {
            trans.values().filter(|x| x["t"].as_f64().unwrap() + x["d"].as_f64().unwrap() + x["delay"].as_f64().unwrap_or(0.0) > t as f64).cloned().collect()
        };
        if step == 0 || step == 35 || r.below(9) == 0 {
            if step == 35 {
                epoch += 1;
                (anims, trans, media) = Default::default();
                events.push(json!([t, "nav", {"epoch": epoch, "url": "https://a.test/2", "title": "2", "kind": "load"}]));
            }
            let a: Vec<Value> = anims.iter().map(|((id, n), (s, rate))| json!([id, n, s, rate])).collect();
            events.push(kf(t, epoch, json!(a), json!(running(&trans, t))));
            media = position(&media, t);
            events.extend(media.map(|m| sample("time", epoch, m)));
        }
        match r.below(6) {
            0 | 1 => {
                let (id, name) = (10 + r.below(3), if r.below(2) == 0 { "spin" } else { "fade" });
                // Paused: the value is the animation's own time.
                let v = if r.below(4) == 0 { (250.0, 0.0) } else { ((t + 12) as f64 - r.below(90) as f64 + 0.3, [1.0, 0.5, 2.0][r.below(3) as usize]) };
                anims.insert((id, name), v);
                events.push(json!([t, "mut", {"epoch": epoch, "anim": [[id, name, [v.0, v.1]]]}]));
            }
            2 | 3 => {
                let (id, p) = (10 + r.below(3), if r.below(2) == 0 { "opacity" } else { "width" });
                let (start, delay) = (((t + 2) as f64 - r.below(20) as f64).max(0.0) + 0.3, r.below(3) * 50);
                // It replaces the element's running one, and outlasts it.
                let old = trans.get(&(id, p)).map_or(0.0, |x: &Value| x["t"].as_f64().unwrap() + x["delay"].as_f64().unwrap() + x["d"].as_f64().unwrap());
                let d = ((100 + r.below(1500)) as f64).max((old - start).ceil());
                let x = json!({"id": id, "p": p, "t": start, "d": d, "delay": delay, "from": "0", "to": "1"});
                trans.insert((id, p), x.clone());
                events.push(json!([t, "mut", {"epoch": epoch, "tr": [x]}]));
            }
            4 => {
                let at = position(&media, t).map_or(0.0, |m| m.1);
                media = Some((t, at, r.below(3) == 0, [1.0, 1.5][r.below(2) as usize]));
                events.push(sample(if media.unwrap().2 { "pause" } else { "play" }, epoch, media.unwrap()));
            }
            _ => events.push(json!([t, "scr", {"epoch": epoch, "id": 0, "x": 0, "y": r.below(500)}])),
        }
        t += if r.below(8) == 0 { 1200 + r.below(2500) } else { 20 + r.below(300) };
    }
    let audio = json!([{"id": "n", "asset": "x", "startMs": 700, "offsetMs": 40, "kind": "narration"}, {"id": "late", "asset": "x", "startMs": 9000, "kind": "mic"}]);
    archive(events, t + 900, audio)
}

/// What a player shows at `t`, by name: the time of each running animation, the progress of each
/// transition, the position of each media element and audio track.
fn shown(doc: &Value, t: f64) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    let events = doc["events"].as_array().unwrap();
    let time = |e: &Value| e[0].as_f64().unwrap();
    let Some(epoch) = events.iter().rfind(|e| e[1] == "kf" && time(e) <= t).map(|e| e[2]["epoch"].clone()) else { return out };
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let mut trans: Vec<Value> = Vec::new();
    for e in events.iter().filter(|e| e[2]["epoch"] == epoch) {
        let p = &e[2];
        // Transitions apply from their own start, wherever they are reported.
        trans.extend(list(&p["tr"]).into_iter().chain(list(&p["frame"]["trans"])));
        if time(e) > t {
            continue;
        }
        let stated = list(&p["frame"]["anims"]).into_iter().map(|x| (x[0].clone(), x[1].clone(), x[2].as_f64().unwrap(), x[3].as_f64().unwrap()));
        let changed = list(&p["anim"]).into_iter().map(|x| (x[0].clone(), x[1].clone(), x[2][0].as_f64().unwrap(), x[2][1].as_f64().unwrap()));
        for (id, name, start, rate) in stated.chain(changed) {
            out.insert(format!("anim {id} {name}"), if rate == 0.0 { start } else { ((t - start) * rate).max(0.0) });
        }
        if e[1] == "media" {
            let ct = p["ct"].as_f64().unwrap() * 1000.0;
            out.insert(format!("media {}", p["id"]), if p["p"] == true { ct } else { ct + (t - time(e)) * p["r"].as_f64().unwrap() });
        }
    }
    trans.sort_by(|a, b| a["t"].as_f64().unwrap().total_cmp(&b["t"].as_f64().unwrap()));
    for x in &trans {
        let n = |k: &str| x[k].as_f64().unwrap_or(0.0);
        let local = t - n("t");
        let here = x["span"].as_array().is_none_or(|s| s[0].as_f64().unwrap() <= t && t < s[1].as_f64().unwrap());
        if here && local >= 0.0 && local <= n("delay") + n("d") {
            out.insert(format!("transition {} {}", x["id"], x["p"]), ((local - n("delay")) / n("d")).max(0.0) * 1000.0);
        }
    }
    for x in list(&doc["audio"]) {
        let local = t - x["startMs"].as_f64().unwrap();
        if local >= 0.0 && local < x["durMs"].as_f64().unwrap_or(f64::INFINITY) {
            let id = x["id"].as_str().unwrap().split('~').next().unwrap().to_string();
            assert!(out.insert(format!("audio {id}"), local * x["rate"].as_f64().unwrap_or(1.0) + x["offsetMs"].as_f64().unwrap_or(0.0)).is_none(), "{id} plays twice at {t}");
        }
    }
    out
}

/// Every instant `kept` (source from, to, speed; joined end to end) shows what it showed.
fn same(name: &str, before: &DcastArchive, after: &DcastArchive, kept: &[(f64, f64, f64)], at: f64) {
    let bad = verify_invariants(after);
    assert!(bad.is_empty(), "{name}: {bad:?}");
    let events: Vec<f64> = before.doc.events.iter().map(|e| e.t as f64).collect();
    let docs = [before, after].map(|a| serde_json::to_value(&a.doc).unwrap());
    let (mut start, mut checked) = (at, 0);
    for &(from, to, speed) in kept {
        for i in 0..90 {
            let t = from + (to - from) * (f64::from(i) + 0.5) / 90.0;
            // Not within a rounded millisecond of a change.
            if t - from < 4.0 || to - t < 4.0 || events.iter().any(|e| (e - t).abs() < 4.0) {
                continue;
            }
            let new = start + (t - from) / speed;
            let (was, is) = (shown(&docs[0], t), shown(&docs[1], new));
            assert!(was.keys().eq(is.keys()), "{name}: @{t} -> @{new}: {was:?} became {is:?}");
            for (k, v) in &was {
                // 1 ms of timeline either way, at the clock's own speed.
                let slack = if k.starts_with("transition") { 25.0 } else { 4.0 } * speed.max(1.0);
                assert!((v - is[k]).abs() <= slack, "{name}: {k} @{t} -> @{new}: {v} became {}", is[k]);
            }
            checked += 1;
        }
        start += (to - from) / speed;
    }
    assert!(checked > 40, "{name}: only {checked} instants compared");
    assert!((after.doc.meta.duration_ms as f64 - start).abs() <= 1.0 || at > 0.0, "{name}: {} != {start}", after.doc.meta.duration_ms);
}

const SEEDS: std::ops::Range<u64> = 1..25;

#[test]
fn the_recordings_are_sound() {
    for seed in SEEDS {
        assert_eq!(verify_invariants(&recording(seed)), vec![], "seed {seed}");
    }
}

#[test]
fn speed_keeps_every_clock() {
    for seed in SEEDS {
        let a = recording(seed);
        let d = a.doc.meta.duration_ms;
        for f in [2.6, 0.4, 1.25] {
            let b = edit(&a, &EditOpts { speed: Some(f), ..Default::default() }).unwrap();
            same(&format!("seed {seed} speed {f}"), &a, &b, &[(0.0, d as f64, f)], 0.0);
        }
        let (s, e) = (d / 3, d / 2);
        let b = edit(&a, &EditOpts { speed: Some(0.5), speed_ranges: vec![(s, e, 4.0)], ..Default::default() }).unwrap();
        same(&format!("seed {seed} speed range"), &a, &b, &[(0.0, s as f64, 0.5), (s as f64, e as f64, 4.0), (e as f64, d as f64, 0.5)], 0.0);
    }
}

#[test]
fn trim_and_cut_keep_every_clock() {
    for seed in SEEDS {
        let a = recording(seed);
        let d = a.doc.meta.duration_ms;
        let (s, e) = (d / 5 + seed * 13, d * 4 / 5);
        let b = edit(&a, &EditOpts { trim: Some((s, e)), ..Default::default() }).unwrap();
        same(&format!("seed {seed} trim"), &a, &b, &[(s as f64, e as f64, 1.0)], 0.0);
        let cuts = vec![(d / 2, d / 2 + 900), (d / 6 + seed * 17, d / 4)];
        let b = edit(&a, &EditOpts { cuts: cuts.clone(), ..Default::default() }).unwrap();
        let kept = [(0, cuts[1].0), (cuts[1].1, cuts[0].0), (cuts[0].1, d)].map(|(s, e)| (s as f64, e as f64, 1.0));
        same(&format!("seed {seed} cut"), &a, &b, &kept, 0.0);
    }
}

#[test]
fn compress_idle_keeps_every_clock() {
    for seed in SEEDS {
        let a = recording(seed);
        let b = edit(&a, &EditOpts { compress_idle: Some((800, 300)), ..Default::default() }).unwrap();
        let (mut kept, mut from) = (Vec::new(), 0.0);
        let times: Vec<u64> = a.doc.events.iter().map(|e| e.t).chain([a.doc.meta.duration_ms]).collect();
        for w in times.windows(2).filter(|w| w[1] - w[0] > 800) {
            kept.push((from, (w[0] + 300) as f64, 1.0));
            from = w[1] as f64;
        }
        if from < a.doc.meta.duration_ms as f64 {
            kept.push((from, a.doc.meta.duration_ms as f64, 1.0));
        }
        assert!(kept.len() > 1);
        same(&format!("seed {seed} idle"), &a, &b, &kept, 0.0);
    }
}

#[test]
fn concat_and_edits_of_edits_keep_every_clock() {
    for seed in SEEDS {
        let (a, b) = (recording(seed), recording(seed + 100));
        let (da, db) = (a.doc.meta.duration_ms as f64, b.doc.meta.duration_ms as f64);
        let joined = concat(vec![a.clone(), b.clone()]).unwrap();
        same(&format!("seed {seed} concat 1"), &a, &joined, &[(0.0, da, 1.0)], 0.001);
        // (The second part's audio tracks get new ids.)
        let (mut b, mut second) = (b, joined);
        b.doc.audio.clear();
        second.doc.audio.clear();
        same(&format!("seed {seed} concat 2"), &b, &second, &[(0.0, db, 1.0)], da);

        // Twice edited: the pieces an edit leaves are cut again.
        let s = (da / 3.0) as u64;
        let once = edit(&a, &EditOpts { cuts: vec![(s, s + 700)], speed: Some(2.0), ..Default::default() }).unwrap();
        let twice = edit(&once, &EditOpts { cuts: vec![(s / 2 + 60, s / 2 + 200)], speed: Some(0.5), ..Default::default() }).unwrap();
        let s = s as f64;
        same(&format!("seed {seed} twice"), &a, &twice, &[(0.0, s, 1.0), (s + 700.0, s + 820.0, 1.0), (s + 1100.0, da, 1.0)], 0.0);
    }
}

/// The reported bug: a dialog's opening animation, at 2.6x, started long after the dialog closed.
#[test]
fn a_fade_is_faster_too() {
    let a = archive(
        vec![
            kf(0, 0, json!([]), json!([])),
            json!([5200, "mut", {"epoch": 0, "anim": [[10, "open", [5200.0, 1.0]]], "tr": [{"id": 11, "p": "opacity", "t": 5200.0, "d": 300.0, "delay": 100.0, "from": "0", "to": "1"}]}]),
        ],
        10_400,
        json!([]),
    );
    let b = edit(&a, &EditOpts { speed: Some(2.0), ..Default::default() }).unwrap();
    let ev = serde_json::to_value(&b.doc.events[1]).unwrap();
    assert_eq!(ev[0], 2600);
    assert_eq!(ev[2]["anim"][0][2], json!([2600.0, 2.0]));
    let tr = &ev[2]["tr"][0];
    assert_eq!((&tr["t"], &tr["d"], &tr["delay"]), (&json!(2600.0), &json!(150.0), &json!(50.0)));
    assert!(tr.get("span").is_none(), "a whole transition is one plain record");
}

/// What older builds wrote (events moved, clocks left behind) fails `verify`, and says why.
#[test]
fn verify_fails_a_file_whose_clocks_were_left_behind() {
    let codes = |a: &DcastArchive| -> Vec<String> { verify_invariants(a).into_iter().map(|v| v.code).collect() };
    let mut old = recording(3);
    old.doc.events.iter_mut().for_each(|e| e.t = (e.t as f64 / 2.6).round() as u64);
    old.doc.meta.duration_ms = (old.doc.meta.duration_ms as f64 / 2.6) as u64;
    assert_eq!(codes(&old), ["CLOCK_OUT_OF_TIMELINE", "CLOCK_AHEAD_OF_EVENT"]);
    let mut slight = recording(3);
    slight.doc.events.iter_mut().for_each(|e| e.t = (e.t as f64 / 1.25).round() as u64);
    assert!(codes(&slight).contains(&"CLOCK_AHEAD_OF_EVENT".to_string()));
}

/// A cut states what a keyframe does not carry: element scroll offsets, the pointer's hover and
/// focus. And the page the cut ends on stays the page.
#[test]
fn a_cut_carries_scroll_pointer_and_page() {
    let mut a = archive(
        vec![
            kf(0, 0, json!([]), json!([])),
            json!([1000, "scr", {"epoch": 0, "id": 10, "x": 0, "y": 120}]),
            json!([1100, "ptr", {"epoch": 0, "k": "m", "x": 5, "y": 6, "id": 11, "hover": [11, 3], "focus": 12, "fv": true}]),
            json!([5000, "mark", {"name": "end"}]),
        ],
        6000,
        json!([]),
    );
    let page: domcast_format::PageEntry = serde_json::from_value(json!({"t": 1500, "url": "https://a.test/#b", "title": "b", "epoch": 0})).unwrap();
    a.doc.meta.pages.push(page);
    let b = edit(&a, &EditOpts { cuts: vec![(500, 2000)], ..Default::default() }).unwrap();
    let at: Vec<Value> = b.doc.events.iter().filter(|e| e.t == 500).map(|e| serde_json::to_value(e).unwrap()).collect();
    let find = |code: &str| at.iter().find(|e| e[1] == code).unwrap_or_else(|| panic!("no {code} at the join: {at:?}"));
    assert_eq!(find("scr")[2]["y"], 120.0);
    assert_eq!((&find("ptr")[2]["hover"], &find("ptr")[2]["focus"], &find("ptr")[2]["fv"]), (&json!([11, 3]), &json!(12), &json!(true)));
    assert_eq!(b.doc.meta.pages.iter().map(|p| (p.t, p.url.as_str())).collect::<Vec<_>>(), [(0, "https://a.test/"), (500, "https://a.test/#b")]);
}
