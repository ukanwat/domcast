//! `insert`: the fragment is in place after every state change, whatever the page does around it.
#![cfg(feature = "html")]

use domcast_format::{DcastArchive, DcastDocument, DcastEvent, DomNode, EventPayload, VNode, VirtualDom, reconstruct_at, verify_archive};
use domcast_opt::{LivePatch, PatchOp, PatchOpts, PatchSpec, Position, patch};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const POSITIONS: [Position; 4] = [Position::Before, Position::Prepend, Position::Append, Position::After];

fn kf(t: u64, epoch: u32, body: Value) -> Value {
    let tree = json!([1, "#doc", {}, [[2, "html", {}, [[3, "head", {}, []], [4, "body", {}, body]]]]]);
    json!([t, "kf", {"epoch": epoch, "frame": {"url": "https://a.test/", "title": "t",
        "vp": {"w": 800, "h": 600, "dpr": 1}, "scroll": [0, 0], "sheets": [], "tree": tree}}])
}

fn archive(events: Vec<Value>) -> DcastArchive {
    let d: DcastDocument = serde_json::from_value(json!({
        "v": 1,
        "meta": {"createdAt": "2026-12-21T00:00:00Z", "generator": "t", "title": "t", "url": "https://a.test/",
                 "viewport": {"w": 800, "h": 600, "dpr": 1}, "colorScheme": "light", "durationMs": 10000, "pages": []},
        "assets": {}, "events": events
    }))
    .unwrap();
    DcastArchive::new(d)
}

fn insert(a: &mut DcastArchive, selector: &str, position: Position, html: &str, range: Option<[u64; 2]>) -> usize {
    let spec = PatchSpec { ops: vec![PatchOp::Insert { selector: selector.into(), position, html: html.into(), range }] };
    let n = patch(a, &spec, &PatchOpts::default()).unwrap().total_matches;
    let report = verify_archive(a);
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    n
}

fn body_html(dom: &VirtualDom) -> String {
    let body = dom.query_selector_all("body").unwrap()[0];
    let html = dom.to_html(body, 99);
    html.strip_prefix("<body>").and_then(|h| h.strip_suffix("</body>")).unwrap().to_string()
}

fn at(a: &DcastArchive, t: u64) -> String {
    body_html(&reconstruct_at(&a.doc, t).unwrap())
}

/// The state after each event, playing from the start (keyframes rebuild it) and, with
/// `kfs: false`, letting the mutations alone carry it within a page.
fn play(doc: &DcastDocument, kfs: bool) -> Vec<(u64, VirtualDom)> {
    let mut dom: Option<VirtualDom> = None;
    let mut out = Vec::new();
    for ev in &doc.events {
        match (&ev.payload, &mut dom) {
            (EventPayload::Kf(kf), Some(d)) if !kfs && d.epoch == kf.epoch => {}
            (EventPayload::Kf(kf), _) => dom = Some(VirtualDom::from_frame(kf.epoch, &kf.frame)),
            (_, Some(d)) => d.apply_event(ev),
            _ => {}
        }
        out.push((ev.t, dom.clone().unwrap()));
    }
    out
}

#[test]
fn each_position_is_the_one_insert_adjacent_html_uses() {
    let page = || archive(vec![kf(0, 0, json!([[10, "ul", {}, [[11, "li", {}, []]]]]))]);
    let expected = [
        "<i></i>x<ul><li></li></ul>",
        "<ul><i></i>x<li></li></ul>",
        "<ul><li></li><i></i>x</ul>",
        "<ul><li></li></ul><i></i>x",
    ];
    for (position, html) in POSITIONS.into_iter().zip(expected) {
        let mut a = page();
        assert_eq!(insert(&mut a, "ul", position, "<i></i>x", None), 1);
        assert_eq!(at(&a, 0), html);
    }
}

#[test]
fn html_is_parsed_for_the_element_it_goes_into() {
    let mut a = archive(vec![kf(0, 0, json!([
        [10, "table", {}, [[11, "tbody", {}, []]]],
        [20, "svg", {}, [[21, "g", {}, [], "svg"]], "svg"]
    ]))]);
    insert(&mut a, "tbody", Position::Append, "<tr><td>1<td>2", None);
    insert(&mut a, "g", Position::After, "<path d='M0 0'/><use xlink:href='#p'/>", None);
    assert_eq!(
        at(&a, 0),
        "<table><tbody><tr><td>1</td><td>2</td></tr></tbody></table><svg><g></g><path d=\"M0 0\"></path><use xlink:href=\"#p\"></use></svg>"
    );
    let dom = reconstruct_at(&a.doc, 0).unwrap();
    let path = dom.query_selector_all("path").unwrap()[0];
    assert!(matches!(&dom.nodes[&path], VNode::Element { ns: Some(domcast_format::Namespace::Svg), .. }));
}

#[test]
fn it_follows_re_renders_moves_removals_and_navigations() {
    let events = || vec![
        kf(0, 0, json!([[10, "main", {}, [[11, "p", {}, []], [12, "b", {}, []]]]])),
        // Before, after and next to the anchor.
        json!([100, "mut", {"epoch": 0, "add": [{"p": 10, "n": [13, "u", {}, []]}, {"p": 10, "prev": 12, "n": [14, "s", {}, []]}, {"p": 10, "prev": 11, "n": [15, "q", {}, []]}]}]),
        // The anchor moves to the front.
        json!([200, "mut", {"epoch": 0, "rem": [12], "add": [{"p": 10, "n": [12, "b", {}, []]}]}]),
        // It goes; its parent is rendered anew with another one.
        json!([300, "mut", {"epoch": 0, "rem": [12]}]),
        json!([400, "mut", {"epoch": 0, "rem": [10], "add": [{"p": 4, "n": [20, "main", {}, [[21, "b", {}, []]]]}]}]),
        json!([500, "nav", {"epoch": 1, "url": "https://a.test/2", "title": "2", "kind": "load"}]),
        // The new page uses the same ids for other nodes.
        kf(500, 1, json!([[12, "p", {}, []], [10, "b", {}, []]])),
    ];
    let mut a = archive(events());
    assert_eq!(insert(&mut a, "b", Position::After, "<i></i>", None), 3);
    let seen: Vec<String> = [0, 100, 200, 300, 400, 500].iter().map(|t| at(&a, *t)).collect();
    assert_eq!(seen, [
        "<main><p></p><b></b><i></i></main>",
        "<main><u></u><p></p><q></q><b></b><i></i><s></s></main>",
        "<main><b></b><i></i><u></u><p></p><q></q><s></s></main>",
        "<main><u></u><p></p><q></q><s></s></main>",
        "<main><b></b><i></i></main>",
        "<p></p><b></b><i></i>",
    ]);
    let mut a = archive(events());
    insert(&mut a, "b", Position::Before, "<i></i>", None);
    assert_eq!(at(&a, 200), "<main><i></i><b></b><u></u><p></p><q></q><s></s></main>");
}

#[test]
fn a_range_shows_it_from_its_start_to_its_end() {
    let mut a = archive(vec![kf(0, 0, json!([[10, "b", {}, []]])), json!([5000, "mut", {"epoch": 0, "attr": [[10, "class", "x"]]}])]);
    insert(&mut a, "b", Position::Append, "<i></i>", Some([1000, 2000]));
    let shown: Vec<bool> = [0, 999, 1000, 2000, 2001, 6000].iter().map(|t| at(&a, *t).contains("<i>")).collect();
    assert_eq!(shown, [false, false, true, true, false, false]);
}

#[test]
fn new_ids_are_unused_even_by_events_that_name_a_removed_node() {
    let mut a = archive(vec![
        kf(0, 0, json!([[10, "b", {}, []]])),
        json!([100, "ptr", {"epoch": 0, "k": "m", "x": 1, "y": 1, "hover": [900, 10]}]),
        json!([200, "mut", {"epoch": 0, "add": [{"p": 4, "n": [500, "u", {}, []]}]}]),
    ]);
    insert(&mut a, "b", Position::Append, "<i></i>", None);
    insert(&mut a, "b", Position::Append, "<s></s>", None);
    let dom = reconstruct_at(&a.doc, 0).unwrap();
    assert_eq!((dom.query_selector_all("i").unwrap(), dom.query_selector_all("s").unwrap()), (vec![901], vec![902]));
}

#[test]
fn it_must_be_self_contained_and_inert() {
    let page = || archive(vec![kf(0, 0, json!([[10, "b", {}, []]]))]);
    let mut a = page();
    insert(&mut a, "b", Position::Append, "<i onclick='x()'></i><script>1</script><img src='data:image/gif;base64,R0lGODlhAQABAAAAACw='>", None);
    assert_eq!(at(&a, 0), "<b><i></i><img src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\"></b>");
    for html in ["<img src='logo.png'>", "<style>b{background:url(https://a.test/x.png)}</style>"] {
        let spec = PatchSpec { ops: vec![PatchOp::Insert { selector: "b".into(), position: Position::Append, html: html.into(), range: None }] };
        assert!(patch(&mut page(), &spec, &PatchOpts::default()).unwrap_err().to_string().contains("data: URL"), "{html}");
        assert!(LivePatch::new(&spec).is_err());
    }
}

/// A random page life: inserts, removals, moves and re-renders (a subtree removed and built anew,
/// or its node kept with other children), a keyframe of the state now and then.
fn random_life(seed: u64) -> Vec<Value> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut pick = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n.max(1) as u64) as usize
    };
    let mut events = vec![kf(0, 0, json!([[10, "ul", {}, [[11, "li", {}, []], [12, "li", {}, []]]], [13, "p", {}, []]]))];
    let mut dom = play(&archive(events.clone()).doc, true).pop().unwrap().1;
    let mut next = 100;
    let tags = ["ul", "li", "p"];
    for step in 1..=40u64 {
        let all: Vec<u32> = dom.query_selector_all("ul, li, p").unwrap();
        let parents: Vec<u32> = all.iter().copied().chain([4]).collect();
        let mut el = |tag: &str, kids: Vec<Value>| { next += 1; json!([next, tag, {}, kids]) };
        let new = { let kid = el(tags[pick(3)], vec![]); el(tags[pick(3)], vec![kid]) };
        let spot = |p: u32, gone: Option<u32>, n: usize| {
            let kids: Vec<u32> = dom.nodes[&p].children().unwrap().iter().copied().filter(|k| Some(*k) != gone).collect();
            if n.is_multiple_of(kids.len() + 1) { Value::Null } else { json!(kids[n % (kids.len() + 1) - 1]) }
        };
        let p = parents[pick(parents.len())];
        let m = match (pick(5), all.is_empty()) {
            (0, _) | (_, true) => json!({"epoch": 0, "add": [{"p": p, "prev": spot(p, None, pick(9)), "n": new}]}),
            (1, _) => json!({"epoch": 0, "rem": [all[pick(all.len())]]}),
            (kind, _) => {
                let id = all[pick(all.len())];
                if id == p || dom.ancestors_of(p).contains(&id) { continue }
                let VNode::Element { tag, .. } = &dom.nodes[&id] else { unreachable!() };
                let n = match kind {
                    2 => serde_json::to_value(subtree(&dom, id)).unwrap(),
                    3 => json!([id, tag, {}, [new]]),
                    _ => new,
                };
                json!({"epoch": 0, "rem": [id], "add": [{"p": p, "prev": spot(p, Some(id), pick(9)), "n": n}]})
            }
        };
        let ev: DcastEvent = serde_json::from_value(json!([step * 100, "mut", m])).unwrap();
        dom.apply_event(&ev);
        events.push(serde_json::to_value(&ev).unwrap());
        if step % 9 == 0 {
            events.push(json!([step * 100, "kf", {"epoch": 0, "frame": dom.to_frame_snapshot()}]));
        }
    }
    events
}

fn subtree(dom: &VirtualDom, id: u32) -> DomNode {
    let VNode::Element { tag, children, .. } = &dom.nodes[&id] else { unreachable!() };
    let mut n = DomNode::element(id, tag.clone());
    *n.children_mut().unwrap() = children.iter().map(|c| subtree(dom, *c)).collect();
    n
}

/// `n` as HTML with node ids, without the inserted `<i>`s; `with` puts one at each `li` instead.
fn show(dom: &VirtualDom, id: u32, with: Option<Position>, out: &mut String) {
    let VNode::Element { tag, children, .. } = &dom.nodes[&id] else { return };
    if tag == "i" {
        if with.is_none() {
            out.push_str("<i>");
        }
        return;
    }
    let mark = |p: Position, out: &mut String| if with == Some(p) && tag == "li" { out.push_str("<i>") };
    mark(Position::Before, out);
    out.push_str(&format!("<{tag}{id}>"));
    mark(Position::Prepend, out);
    children.iter().for_each(|c| show(dom, *c, with, out));
    mark(Position::Append, out);
    out.push_str("</>");
    mark(Position::After, out);
}

/// On random page lives, at every moment: the page is as recorded plus one fragment in place at
/// each `li`; playing without the keyframes, playing with them and seeking agree; and no
/// recorded id was taken.
#[test]
fn property_recorded_page_plus_fragments_at_every_moment_played_or_sought() {
    let mut inserted = 0;
    for seed in 1..=150u64 {
        let original = archive(random_life(seed));
        let recorded: BTreeSet<u32> = play(&original.doc, true).iter().flat_map(|(_, d)| d.nodes.keys().copied().collect::<Vec<_>>()).collect();
        let html = |doms: Vec<(u64, VirtualDom)>, with| -> BTreeMap<u64, String> {
            doms.into_iter().map(|(t, d)| { let mut s = String::new(); show(&d, d.root_id, with, &mut s); (t, s) }).collect()
        };
        for position in POSITIONS {
            let mut a = original.clone();
            insert(&mut a, "li", position, "<i></i>", None);
            let expected = html(play(&original.doc, true), Some(position));
            assert_eq!(html(play(&a.doc, true), None), expected, "seed {seed} {position:?} played");
            assert_eq!(html(play(&a.doc, false), None), expected, "seed {seed} {position:?} played without keyframes");
            let sought = expected.keys().map(|t| (*t, reconstruct_at(&a.doc, *t).unwrap())).collect();
            assert_eq!(html(sought, None), expected, "seed {seed} {position:?} sought");
            for (_, d) in play(&a.doc, true) {
                let new = d.query_selector_all("i").unwrap();
                inserted += new.len();
                assert!(new.iter().all(|i| !recorded.contains(i)));
            }
        }
    }
    assert!(inserted > 10_000, "{inserted}");
}
