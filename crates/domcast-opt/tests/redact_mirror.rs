//! A secret typed into a page is a value over time, and pages copy it while it is typed: into a
//! text node they replace on every key, a text node they update, re-rendered markup, attributes,
//! the console. A text rule must leave no start of it in any copy, `--verify-no-pii` must see
//! what an incomplete redaction left, and text that has nothing to do with it must stay.
#![recursion_limit = "256"]

use domcast_format::{DcastArchive, DcastDocument, DcastEvent};
use domcast_opt::{LivePatch, PiiKind, PatchOp, PatchOpts, PatchSpec, patch, verify_no_pii, verify_patched, verify_patterns};
use serde_json::{Value, json};

const EMAIL: &str = r"re:/[\w.+-]+@[\w-]+\.[\w.]+/";
const NAME: &str = "re:/Jane Doe/";
const MAIL: &str = "jane.doe@example.com";
const RED: &str = "[REDACTED]";

fn doc(body: Value, events: Vec<Value>) -> DcastArchive {
    let mut evs = vec![kf(0, body)];
    evs.extend(events);
    let d: DcastDocument = serde_json::from_value(json!({
        "v": 1,
        "meta": {"createdAt": "2026-12-24T00:00:00Z", "generator": "t", "title": "t", "url": "https://a.test/",
                 "viewport": {"w": 800, "h": 600, "dpr": 1}, "colorScheme": "light", "durationMs": 10000, "pages": []},
        "assets": {}, "events": evs
    }))
    .unwrap();
    DcastArchive::new(d)
}

fn kf(t: u64, body: Value) -> Value {
    let tree = json!([1, "#doc", {}, [[2, "html", {}, [[3, "head", {}, []], [4, "body", {}, body]]]]]);
    json!([t, "kf", {"epoch": 0, "frame": {"url": "https://a.test/", "title": "t",
        "vp": {"w": 800, "h": 600, "dpr": 1}, "scroll": [0, 0], "sheets": [], "tree": tree}}])
}

fn mutation(t: usize, m: Value) -> Value {
    let mut m = m;
    m["epoch"] = json!(0);
    json!([t, "mut", m])
}

fn typed(t: usize, id: u32, v: &str) -> Value {
    json!([t, "inp", {"epoch": 0, "id": id, "val": v}])
}

fn rules(patterns: &[&str]) -> PatchSpec {
    PatchSpec {
        ops: patterns
            .iter()
            .map(|p| PatchOp::Redact { selector: None, pattern: Some((*p).into()), placeholder: Some(RED.into()), blur_class: None, blur: false, range: None })
            .collect(),
    }
}

/// Every string of the events (values only), as patched.
fn strings(a: &DcastArchive) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(o) => o.values().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(&serde_json::to_value(&a.doc).unwrap(), &mut out);
    out
}

/// No string is a start of `secret` and none holds one of three characters or more.
fn assert_gone(a: &DcastArchive, secret: &str) {
    for s in strings(a) {
        assert!(s.is_empty() || !secret.starts_with(&s), "{s:?} is a start of {secret:?}");
        assert!(!s.contains(&secret[..3]), "{s:?} holds a start of {secret:?}");
    }
}

fn redact_and_check(a: &mut DcastArchive, patterns: &[&str], secrets: &[&str]) {
    patch(a, &rules(patterns), &PatchOpts::default()).unwrap();
    for s in secrets {
        assert_gone(a, s);
    }
    let own: Vec<String> = patterns.iter().map(|p| p.to_string()).collect();
    assert_eq!(verify_no_pii(a), []);
    assert_eq!(verify_patterns(a, &own).unwrap(), []);
}

fn has(a: &DcastArchive, s: &str) -> bool {
    strings(a).iter().any(|x| x == s)
}

/// `el.textContent = value` on every key: each state is a new text node (from `first`).
fn replaced(parent: u32, first: u32, was: u32, text: &str, t0: usize) -> Vec<Value> {
    (1..=text.len())
        .map(|n| {
            let prev = if n == 1 { was } else { first + n as u32 - 2 };
            mutation(t0 + 50 * n, json!({"rem": [prev], "add": [{"p": parent, "n": [first + n as u32 - 1, "#t", &text[..n]]}]}))
        })
        .collect()
}

/// The shipped leak: an input, and an element whose text node is replaced on every key.
#[test]
fn a_mirror_that_replaces_its_text_node_is_redacted_at_every_key() {
    let mut events = Vec::new();
    for (n, m) in replaced(20, 100, 21, MAIL, 100).into_iter().enumerate() {
        events.push(m);
        events.push(typed(150 + 50 * n, 10, &MAIL[..n + 1]));
    }
    for (n, m) in replaced(22, 200, 23, "Jane Doe", 3000).into_iter().enumerate() {
        events.push(typed(3050 + 50 * n, 11, &"Jane Doe"[..n + 1]));
        events.push(m);
    }
    let mut a = doc(
        json!([[10, "input", {}], [11, "input", {}], [20, "em", {}, [[21, "#t", "Your email"]]], [22, "b", {}, [[23, "#t", "Your name"]]],
               [30, "p", {}, [[31, "#t", "Free up to four berths"]]]]),
        events,
    );
    redact_and_check(&mut a, &[EMAIL, NAME], &[MAIL, "Jane Doe"]);
    assert!(has(&a, "Free up to four berths"));
}

/// The same with no input to learn the value from (a key handler, a page typing by itself).
#[test]
fn successive_texts_of_one_element_are_one_field() {
    let body = json!([[20, "em", {}, [[21, "#t", "…"]]], [30, "p", {}, [[31, "#t", "other"]]]]);
    let mut a = doc(body.clone(), replaced(20, 100, 21, MAIL, 100));
    redact_and_check(&mut a, &[EMAIL], &[MAIL]);
    assert!(has(&a, "other"));

    // Emptied in one read and filled in a later one.
    let mut events = Vec::new();
    for n in 1..=MAIL.len() {
        let id = 100 + n as u32;
        let old = if n == 1 { 21 } else { id - 1 };
        events.push(mutation(100 * n, json!({"rem": [old]})));
        events.push(mutation(100 * n + 50, json!({"add": [{"p": 20, "n": [id, "#t", &MAIL[..n]]}]})));
    }
    let mut a = doc(body.clone(), events);
    redact_and_check(&mut a, &[EMAIL], &[MAIL]);

    // Updated in place.
    let events = (1..=MAIL.len()).map(|n| mutation(50 * n, json!({"txt": [[21, &MAIL[..n]]]}))).collect();
    let mut a = doc(body, events);
    redact_and_check(&mut a, &[EMAIL], &[MAIL]);
}

/// `el.innerHTML = '<b>' + value + '</b>…'` on every key: the elements are new too.
#[test]
fn re_rendered_markup_is_the_same_field() {
    let render = |n: usize, id: u32| {
        json!([{"p": 20, "n": [id, "small", {}, [[id + 1, "#t", "Preview"]]]},
               {"p": 20, "prev": id, "n": [id + 2, "b", {"data-v": &MAIL[..n]}, [[id + 3, "#t", &MAIL[..n]]]]}])
    };
    let mut events = Vec::new();
    for n in 1..=MAIL.len() {
        let id = 100 + 10 * n as u32;
        let rem = if n == 1 { json!([]) } else { json!([id - 10, id - 8]) };
        events.push(mutation(50 * n, json!({"rem": rem, "add": render(n, id)})));
    }
    let mut a = doc(json!([[20, "div", {}, []]]), events);
    redact_and_check(&mut a, &[EMAIL], &[MAIL]);
    assert!(has(&a, "Preview"), "a sibling that says the same all along stays");
}

/// A keyframe that itself carries the replaced node (an `edit --cut` joins two states).
#[test]
fn a_replacement_across_a_keyframe_is_followed() {
    let mut a = doc(
        json!([[20, "em", {}, [[21, "#t", "jane.d"]]]]),
        vec![kf(1000, json!([[20, "em", {}, [[90, "#t", "jane.doe@ex"]]]])), kf(2000, json!([[20, "em", {}, [[95, "#t", MAIL]]]]))],
    );
    redact_and_check(&mut a, &[EMAIL], &[MAIL]);
}

/// Copies that never show the whole value: the states the input held are the secret.
#[test]
fn starts_of_a_typed_secret_are_redacted_wherever_they_were_copied() {
    let mut events = Vec::new();
    for n in 1..=MAIL.len() {
        events.push(typed(50 * n, 10, &MAIL[..n]));
    }
    events.push(mutation(380, json!({"add": [
        {"p": 4, "prev": 30, "n": [40, "p", {"title": "jane.do", "aria-label": "No results for jane.do"}, [[41, "#t", "No results for “jane.do”"]]]}]})));
    events.push(json!([381, "log", {"lvl": "log", "text": "value: jane.do"}]));
    events.push(json!([382, "net", {"method": "GET", "url": "https://a.test/suggest?q=jane.doe%40e&n=5", "status": 200, "durMs": 3}]));
    events.push(json!([383, "nav", {"epoch": 0, "url": "https://a.test/?q=jane.do", "title": "jane.do - Search", "kind": "spa"}]));
    events.push(json!([384, "ptr", {"epoch": 0, "k": "c", "x": 1, "y": 1, "id": 40, "label": "No results for “jane.do”"}]));
    events.push(json!([385, "mark", {"name": "typed jane.do", "data": {"v": ["jane.do"]}}]));
    events.push(json!([386, "css", {"epoch": 0, "op": "add", "sheetId": 5, "css": ".jane { color: red } .x::after { content: \"jane.do\" }"}]));
    events.sort_by_key(|e| e[0].as_u64());
    let mut a = doc(json!([[10, "input", {}], [30, "p", {}, [[31, "#t", "janeway and co"]]]]), events);
    a.doc.annotations.push(serde_json::from_value(json!({"id": "a1", "t": 300, "kind": "note", "text": "types jane.do here"})).unwrap());
    a.doc.meta.title = "jane.do - Search".into();
    patch(&mut a, &rules(&[EMAIL]), &PatchOpts::default()).unwrap();
    let left = strings(&a);
    assert!(!left.iter().any(|s| s.contains("jane.")), "{left:#?}");
    // In place where it is part of a longer string; stylesheet code and other words stay.
    for kept in ["value: [REDACTED]", "[REDACTED] - Search", "types [REDACTED] here", "No results for “[REDACTED]”", "janeway and co",
                 ".jane { color: red } .x::after { content: \"[REDACTED]\" }", "https://a.test/?q=[REDACTED]"] {
        assert!(has(&a, kept), "{kept:?} in {left:#?}");
    }
}

/// A copy shorter than a word is known by its moment: set to what the input held right then.
#[test]
fn a_short_copy_made_as_the_secret_is_typed_is_redacted() {
    let mut events = vec![mutation(100, json!({"add": [{"p": 20, "n": [40, "#t", "J"]}]}))];
    for n in 1..=8 {
        events.push(typed(100 * n, 10, &"Jane Doe"[..n]));
    }
    // A keyframe while the input holds `J` only says again what is there.
    let own = json!([[10, "input", {}], [20, "i", {}, [[40, "#t", "J"]]], [30, "p", {}, [[31, "#t", "J"]]]]);
    events.insert(2, kf(150, own));
    let mut a = doc(json!([[10, "input", {}], [20, "i", {}, []], [30, "p", {}, [[31, "#t", "J"]]]]), events);
    patch(&mut a, &rules(&[NAME]), &PatchOpts::default()).unwrap();
    let kept: Vec<String> = strings(&a).into_iter().filter(|s| s == "J").collect();
    assert_eq!(kept.len(), 2, "the avatar's J goes, the page's own J stays");
}

/// `Hello, ` and the name are two text nodes side by side: the name's history is redacted, the
/// text next to it is not. A value split over text nodes is matched as the page shows it.
#[test]
fn text_nodes_side_by_side() {
    let mut events = Vec::new();
    for n in 1..=8usize {
        let id = 100 + n as u32;
        let old = if n == 1 { 22 } else { id - 1 };
        events.push(mutation(50 * n, json!({"rem": [old], "add": [{"p": 20, "prev": 21, "n": [id, "#t", &"Jane Doe"[..n]]}]})));
    }
    let mut a = doc(json!([[20, "p", {}, [[21, "#t", "Hello, "], [22, "#t", "you"], [23, "#t", "!"]]]]), events);
    redact_and_check(&mut a, &[NAME], &["Jane Doe"]);
    assert!(has(&a, "Hello, ") && has(&a, "!"));

    // One text node per key (a terminal's echo).
    let events = MAIL.char_indices().map(|(i, c)| {
        let prev = if i == 0 { 21 } else { 99 + i as u32 };
        mutation(50 * (i + 1), json!({"add": [{"p": 20, "prev": prev, "n": [100 + i as u32, "#t", c.to_string()]}]}))
    });
    let mut a = doc(json!([[20, "pre", {}, [[21, "#t", "login: "]]]]), events.collect());
    assert_ne!(verify_no_pii(&a), [], "the page shows the address");
    redact_and_check(&mut a, &[EMAIL], &[]);
    assert!(has(&a, "login: ") && !has(&a, "j") && !has(&a, "@"), "{:?}", strings(&a));
}

/// An iframe's document is recorded whole on every change, under the re-added `<iframe>`.
#[test]
fn a_mirror_inside_an_iframe() {
    let frame = |n: usize, id: u32| {
        json!([20, "iframe", {}, [[21, "#f", {"url": "https://a.test/f", "title": "", "vp": {"w": 100, "h": 100, "dpr": 1}, "scroll": [0, 0], "sheets": [],
            "tree": [22, "#doc", {}, [[23, "html", {}, [[24, "body", {}, [[25, "em", {}, [[id, "#t", &MAIL[..n]]]], [26, "p", {}, [[27, "#t", "frame text"]]]]]]]]]}]]])
    };
    let events = (2..=MAIL.len()).map(|n| mutation(50 * n, json!({"rem": [20], "add": [{"p": 4, "n": frame(n, 100 + n as u32)}]}))).collect();
    let mut a = doc(json!([frame(1, 101)]), events);
    redact_and_check(&mut a, &[EMAIL], &[MAIL]);
    assert!(has(&a, "frame text"));
}

/// What redaction must not touch: other uses of the same input, other rows of a list, text that
/// is merely short, markup.
#[test]
fn unrelated_text_stays() {
    let row = |id: u32, s: &str| json!([id, "li", {"class": "main"}, [[id + 1, "#t", s]]]);
    let mut events = Vec::new();
    let mut t = 0;
    for (k, item) in ["Milk", "Bread", "main@acme.io"].iter().enumerate() {
        for n in 1..=item.len() {
            t += 50;
            events.push(typed(t, 10, &item[..n]));
        }
        t += 50;
        events.push(mutation(t, json!({"add": [{"p": 20, "n": row(40 + 10 * k as u32, item)}]})));
        events.push(typed(t, 10, ""));
    }
    // The list is rendered again without its last row (new nodes throughout).
    events.push(mutation(t + 100, json!({"rem": [40, 50, 60], "add": [
        {"p": 20, "n": row(70, "main@acme.io")}, {"p": 20, "prev": 70, "n": row(80, "Bread")}]})));
    let mut a = doc(
        json!([[10, "input", {}], [20, "ul", {}, []], [30, "main", {"class": "main", "id": "main"}, [[31, "#t", "m"], [32, "b", {}, [[33, "#t", "1"]]]]]]),
        events,
    );
    redact_and_check(&mut a, &[EMAIL], &[]);
    let left = strings(&a);
    for s in ["Milk", "Bread", "main", "m", "1"] {
        assert!(has(&a, s), "{s:?} stays: {left:?}");
    }
    assert!(!left.iter().any(|s| s.contains("main@") || s == "mai"), "{left:?}");
}

/// What the build before this one wrote: every value of the input redacted, and the starts left
/// in the mirror up to the state that matched.
fn half_redacted() -> DcastArchive {
    let mut events = Vec::new();
    for (n, mut m) in replaced(20, 100, 21, MAIL, 100).into_iter().enumerate() {
        if n + 3 >= MAIL.len() {
            m[2]["add"][0]["n"][2] = json!(RED);
        }
        events.push(m);
        events.push(typed(150 + 50 * n, 10, RED));
    }
    doc(json!([[10, "input", {}], [20, "em", {}, [[21, "#t", "Your email"]]]]), events)
}

#[test]
fn verification_fails_on_a_half_redacted_mirror_and_patch_completes_it() {
    let mut a = half_redacted();
    let found = verify_no_pii(&a);
    assert_eq!(found.len(), 1, "one finding for the field: {found:?}");
    assert_eq!(verify_patterns(&a, &[EMAIL.into()]).unwrap().len(), 1);
    redact_and_check(&mut a, &[EMAIL], &[MAIL]);
}

/// Live, a mirror is known from the first key it copies: later ones are never sent.
#[test]
fn live_a_mirror_is_redacted_from_the_first_key_it_copies() {
    for mirror_first in [true, false] {
        let mut live = LivePatch::new(&rules(&[EMAIL])).unwrap();
        let mut sent = Vec::new();
        let mut events = vec![kf(0, json!([[10, "input", {}], [20, "em", {}, [[21, "#t", "Your email"]]]]))];
        for (n, m) in replaced(20, 100, 21, MAIL, 100).into_iter().enumerate() {
            let i = typed(150 + 50 * n, 10, &MAIL[..n + 1]);
            events.extend(if mirror_first { [m, i] } else { [i, m] });
        }
        for e in events {
            let mut e: DcastEvent = serde_json::from_value(e).unwrap();
            assert!(live.apply(&mut e));
            sent.push(serde_json::to_value(&e).unwrap());
        }
        let text = Value::Array(sent).to_string();
        assert!(!text.contains("\"ja"), "{text}");
        assert_eq!(text.contains("\"j\""), mirror_first, "{text}");
    }
}

/// Any placeholder: a short one in a value is no proof that the value was redacted.
#[test]
fn a_custom_placeholder_leaves_no_start() {
    let mail = "jane-doe@example.com";
    for (with, op) in [("-", "redact"), ("alex", "replace")] {
        let mut a = doc(json!([[20, "em", {}, [[21, "#t", "Your e-mail"]]], [30, "p", {}, [[31, "#t", "built-in"]]]]), replaced(20, 100, 21, mail, 100));
        let spec = if op == "redact" { json!({"op": op, "match": EMAIL, "placeholder": with}) } else { json!({"op": op, "match": EMAIL, "with": with}) };
        patch(&mut a, &serde_json::from_value(json!({ "ops": [spec] })).unwrap(), &PatchOpts::default()).unwrap();
        assert_gone(&a, mail);
        assert!(has(&a, "built-in"));
    }
}

/// A typo on the way: no part of what a matching field held is kept around a start.
#[test]
fn a_mistyped_state_is_replaced_whole() {
    let states = ["ajne", "ajne jane.do", "jane.doe@example.com"];
    let events = states.iter().enumerate().map(|(i, s)| typed(100 * (i + 1), 10, s)).collect();
    let mut a = doc(json!([[10, "input", {}]]), events);
    redact_and_check(&mut a, &[EMAIL], &[MAIL]);
    assert!(!strings(&a).iter().any(|s| s.contains("ajne")), "{:?}", strings(&a));
}

/// Outside the DOM too, a string that repeats what a secret field said goes, however short.
#[test]
fn titles_and_labels_that_repeat_a_secret_field() {
    let mut events = Vec::new();
    for (n, m) in replaced(20, 100, 21, MAIL, 100).into_iter().enumerate() {
        events.push(m);
        if n == 1 {
            events.push(json!([201, "nav", {"epoch": 0, "url": "https://a.test/", "title": "ja", "kind": "spa"}]));
            events.push(json!([202, "ptr", {"epoch": 0, "k": "c", "x": 1, "y": 1, "id": 20, "label": "ja"}]));
        }
    }
    events.push(json!([5000, "log", {"lvl": "log", "text": "java"}]));
    let mut a = doc(json!([[20, "em", {}, [[21, "#t", "Your email"]]]]), events);
    redact_and_check(&mut a, &[EMAIL], &[MAIL]);
    assert!(has(&a, "java"));
}

/// Several keys in one read of the page: the console said a start no field was seen to hold.
#[test]
fn a_start_no_read_caught_is_still_a_start() {
    let log = |t: u64, s: &str| json!([t, "log", {"lvl": "log", "text": s}]);
    let events = vec![typed(100, 10, "jan"), log(140, "draft jane"), log(150, "draft jane.doe@ex"), typed(200, 10, MAIL), log(300, "janet")];
    let mut a = doc(json!([[10, "input", {}]]), events);
    patch(&mut a, &rules(&[EMAIL]), &PatchOpts::default()).unwrap();
    assert!(has(&a, "draft [REDACTED]") && has(&a, "janet") && !strings(&a).iter().any(|s| s.contains("jane.") || s == "draft jane"), "{:?}", strings(&a));
}

/// The initial is set in a read in which the input already holds more.
#[test]
fn a_short_copy_set_a_key_late() {
    let set = mutation(100, json!({"add": [{"p": 20, "n": [40, "#t", "J"]}]}));
    for events in [vec![set.clone(), typed(100, 10, "Jan"), typed(200, 10, "Jane Doe")], vec![typed(90, 10, "Jane Doe"), set]] {
        let mut a = doc(json!([[10, "input", {}], [20, "i", {}, []]]), events);
        patch(&mut a, &rules(&[NAME]), &PatchOpts::default()).unwrap();
        assert!(!has(&a, "J"));
    }
}

/// `patch --replace me=you --verify-no-pii`: what the run itself wrote is no residue, exactly
/// that and nothing near it.
#[test]
fn text_the_run_wrote_is_not_a_finding() {
    let replace = |pattern: &str, with: &str| PatchSpec {
        ops: vec![PatchOp::Replace { pattern: pattern.into(), with: with.into(), selector: None, range: None }],
    };
    let page = || {
        let mut events = replaced(20, 100, 21, MAIL, 100);
        events.extend((1..=MAIL.len()).map(|n| typed(100 + 50 * n, 10, &MAIL[..n])));
        events.sort_by_key(|e| e[0].as_u64());
        doc(
            json!([[10, "input", {}], [20, "em", {}, [[21, "#t", "Your email"]]],
                   [30, "a", {"href": "/u?to=jane.doe%40example.com"}, [[31, "#t", "Mail"]]],
                   // The address right after another word, in one line of text.
                   [40, "p", {}, [[41, "b", {}, [[42, "#t", "To"]]], [43, "#t", MAIL]]]]),
            events,
        )
    };
    for rule in [MAIL, EMAIL, "preset:pii"] {
        let spec = replace(rule, "alex@example.com");
        let mut a = page();
        patch(&mut a, &spec, &PatchOpts::default()).unwrap();
        assert_gone(&a, MAIL);
        assert!(has(&a, "alex@example.com"));
        assert_eq!(verify_patched(&a, &spec).unwrap(), [], "{rule}");
        // Another run did not write it.
        assert_ne!(verify_no_pii(&a), []);
        assert_ne!(verify_patched(&a, &replace("x", "sam@example.com")).unwrap(), []);
    }
    // Any other address still fails, also one that ends in the replacement.
    for other in ["bob@example.com", "jane.alex@example.com", "alex@example.com.au", "/u?to=bob%40example.com"] {
        let mut a = doc(json!([[20, "p", {"title": other}, [[21, "#t", MAIL]]]]), vec![]);
        let spec = replace(MAIL, "alex@example.com");
        patch(&mut a, &spec, &PatchOpts::default()).unwrap();
        let kinds: Vec<_> = verify_patched(&a, &spec).unwrap().iter().map(|f| f.kind).collect();
        assert_eq!(kinds, [PiiKind::Email], "{other}");
        // A replacement that matches its own rule does not switch the rule off.
        let kinds: Vec<_> = verify_patched(&a, &replace(EMAIL, "alex@example.com")).unwrap().iter().map(|f| f.kind).collect();
        assert_eq!(kinds, [PiiKind::Email, PiiKind::Pattern], "{other}");
    }
}
