// Skarhaven, a made-up harbour, on one Tuesday. Everything the app shows comes from here.
import { CHANNEL, KEEP, tide, clearance, clock, windows } from "/domcast/slackwater/assets/tide.js";
export const NOW = 7.6; // 07:36, for good

export const quays = [
  ["Fish Quay", [["F1", 90, 5.5], ["F2", 110, 5.5]]],
  ["Timber Wharf", [["T1", 140, 7.5], ["T2", 160, 7.5]]],
  ["Ferry Terminal", [["R1", 200, 7], ["R2", 200, 7]]],
  ["Container Terminal", [["C1", 230, 10.5], ["C2", 230, 10.5], ["C3", 300, 11]]],
  ["Outer Arm", [["A1", 210, 10], ["A2", 230, 10], ["A3", 250, 11]]],
];
export const berths = quays.flatMap(([quay, bs]) => bs.map(([n, len, depth], i) => ({ n, quay, len, depth, last: i === bs.length - 1 })));
export const kinds = { box: ["Container", "container"], ferry: ["Ferry", "car"], timber: ["Timber", "trees"], bulk: ["Bulk", "package"], tank: ["Tanker", "fuel"], fish: ["Fishing", "fish"], cargo: ["General cargo", "ship"] };
const at = (n) => berths.findIndex((b) => b.n === n);

// name, kind, length, draught, berth, arrives, stays, from, to, agent
export const ships = [
  ["Ostrea", "fish", 62, 3.8, "F1", 1, 5.5, "Lyngsund", "Lyngsund", "Harbour office"],
  ["Marit Sund", "fish", 84, 5.1, "F1", 9.25, 5.5, "Fishing grounds", "Hamnvik", "Nordbank Seafood"],
  ["Tern", "fish", 48, 3.2, "F1", 17, 5, "Fishing grounds", "Lyngsund", "Harbour office"],
  ["Silver Darling", "fish", 71, 4.4, "F2", 3.5, 4.5, "Fishing grounds", "Velling", "Nordbank Seafood"],
  ["Ingrid Voe", "fish", 104, 5.4, "F2", 14, 7, "Kestrel Bay", "Orrness", "Nordbank Seafood"],
  ["Calder Bay", "timber", 128, 6.9, "T1", 1.5, 5.5, "Orrness", "Saltmouth", "Brandt & Moe"],
  ["Fenna", "timber", 92, 5.6, "T1", 10, 5, "Velling", "Dunmarra", "Brandt & Moe"],
  ["Lindgren", "timber", 118, 6.2, "T1", 16.5, 5, "Hamnvik", "Velling", "Brandt & Moe"],
  ["Norrland Pine", "timber", 152, 7.3, "T2", 5, 8.5, "Hamnvik", "Saltmouth", "Brandt & Moe"],
  ["Aldis", "cargo", 118, 6.1, "T2", 12.25, 7, "Saltmouth", "Orrness", "Vik Shipping"],
  ["Skarfjell", "ferry", 164, 5.4, "R1", 0.5, 5, "Orrness", "Orrness", "Fjordline North"],
  ["Skarfjell II", "ferry", 164, 5.4, "R1", 7, 3.25, "Velling", "Orrness", "Fjordline North"],
  ["Kittiwake", "ferry", 142, 4.9, "R1", 12, 3, "Kestrel Bay", "Kestrel Bay", "Island Ferries"],
  ["Skarfjell III", "ferry", 164, 5.4, "R1", 17, 5.5, "Orrness", "Velling", "Fjordline North"],
  ["Razorbill", "ferry", 142, 4.9, "R2", 5, 3, "Kestrel Bay", "Lyngsund", "Island Ferries"],
  ["Guillemot", "ferry", 142, 4.9, "R2", 9.5, 3.5, "Lyngsund", "Kestrel Bay", "Island Ferries"],
  ["Puffin", "ferry", 142, 4.9, "R2", 15.5, 3.75, "Kestrel Bay", "Kestrel Bay", "Island Ferries"],
  ["Helga Brandt", "box", 172, 7.6, "C1", 1.75, 12.25, "Saltmouth", "Dunmarra", "Vik Shipping"],
  ["Orrin Trader", "box", 168, 7.4, "C1", 15, 4.25, "Dunmarra", "Hamnvik", "Vik Shipping"],
  ["Baltic Heron", "box", 184, 7.9, "C2", 3, 11.5, "Orrness", "Saltmouth", "Meridian Box"],
  ["Sound Express", "box", 140, 6.8, "C2", 16, 4, "Velling", "Velling", "Meridian Box"],
  ["Halcyon Reach", "box", 204, 8.7, "C3", 9.5, 13, "Dunmarra", "Saltmouth", "Meridian Box"],
  ["Great Skua", "bulk", 188, 8.4, "A1", 3, 12.25, "Saltmouth", "Velling", "Coastal Aggregates"],
  ["Storm Petrel", "cargo", 121, 5.9, "A1", 18, 4, "Hamnvik", "Cable grounds", "Vik Shipping"],
  ["Ardent", "tank", 176, 8.1, "A3", 2.5, 13, "Dunmarra", "Dunmarra", "Skar Bunkers"],
  ["Mellum", "bulk", 158, 7.2, "A2", 1, 5.5, "Velling", "Orrness", "Coastal Aggregates"],
  ["Cinder Point", "bulk", 162, 7.5, "A2", 14.25, 5, "Orrness", "Saltmouth", "Coastal Aggregates"],
  ["Lumen", "tank", 144, 6.7, "A3", 17.5, 2.75, "Saltmouth", "Kestrel Bay", "Skar Bunkers"],
].map(([name, kind, loa, draught, b, arr, stay, from, to, agent], id) => ({ id, name, kind, loa, draught, berth: at(b), arr, stay, from, to, agent, call: `SK-${2204 + id}` }));

export const messages = [
  { from: "Meridian Box", who: "Tomas Rehn", at: 7.35, ship: "Halcyon Reach", unread: true, title: "Halcyon Reach is running early", body: ["Morning. She made good speed overnight and can be at the pilot station for 08:45.", "Can you take her at 09:30 instead of on the afternoon tide?"] },
  { from: "Pilot station", who: "Sunniva Aas", at: 7.1, ship: "Great Skua", unread: true, title: "Great Skua: two tugs for departure", body: ["Westerly 18 knots by three o'clock. I'd like both tugs on her for the swing."] },
  { from: "Brandt & Moe", who: "Elise Moe", at: 6.8, ship: "Norrland Pine", unread: true, title: "Norrland Pine needs another hour and a half", body: ["Crane 2 is back up but we lost the early shift. We'll finish loading at 13:30, not noon."] },
  { from: "Island Ferries", who: "Duty desk", at: 6.6, ship: "Puffin", title: "Puffin back in service", body: ["Bow door repaired and signed off. She'll take the 15:30 as timetabled."] },
  { from: "Skar Bunkers", who: "Jon Eide", at: 6.4, ship: "Ardent", title: "Ardent hoses connected 06:20", body: ["Discharging at the planned rate. No change to departure."] },
];

export const enough = (s, t) => clearance(t, s.draught) >= KEEP;
export const fits = (s, b) => berths[b].len >= s.loa && berths[b].depth >= s.draught;
const overlaps = (a, b) => a !== b && a.berth === b.berth && a.arr < b.arr + b.stay && b.arr < a.arr + a.stay;
const holder = (s) => ships.find((o) => overlaps(s, o) && (o.arr < s.arr || (o.arr === s.arr && o.id < s.id)));
const next = (s, t) => clock(windows(s.draught, t, t + 26)[0][0]);
// Why a ship can't have its slot, the way a harbour master would say it.
export function trouble(s) {
  const b = berths[s.berth];
  if (b.len < s.loa) return `${s.name} is ${s.loa - b.len} m too long for ${b.n}.`;
  if (b.depth < s.draught) return `${s.name} is too deep for ${b.n}.`;
  if (!enough(s, s.arr)) return `Too little water at ${clock(s.arr)}. Next window opens ${next(s, s.arr)}.`;
  if (!enough(s, s.arr + s.stay)) return `Can't leave at ${clock(s.arr + s.stay)}. Next window opens ${next(s, s.arr + s.stay)}.`;
  const o = holder(s);
  return o ? `${o.name} holds ${b.n} until ${clock(o.arr + o.stay)}.` : null;
}
// The nearest free slot: least waiting first, then the fewest berths along the quay. Nothing that
// is already due can move into the past.
export function settle(s) {
  let best = null;
  const was = { berth: s.berth, arr: s.arr };
  for (let b = 0; b < berths.length; b++) for (let q = Math.ceil(NOW * 4); q < 96; q++) {
    s.berth = b; s.arr = q / 4;
    if (!fits(s, b) || !enough(s, s.arr) || !enough(s, s.arr + s.stay) || ships.some((o) => overlaps(s, o))) continue;
    const cost = Math.abs(s.arr - was.arr) + 1.5 * Math.abs(b - was.berth);
    if (!best || cost < best.cost) best = { berth: b, arr: s.arr, cost };
  }
  Object.assign(s, best ? { berth: best.berth, arr: best.arr } : was);
  return !!best;
}
export const phase = (s) => (trouble(s) ? "Clash" : NOW > s.arr + s.stay ? "Sailed" : NOW >= s.arr ? "Alongside" : s.arr - NOW < 2 ? "Inbound" : "Expected");
export { CHANNEL, KEEP, tide, clearance, clock, windows };
