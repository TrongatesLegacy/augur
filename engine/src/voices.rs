//! The chat lines under the pick: one call in five voices, worded by confidence, with the favourite's biggest
//! advantage as the reason. Each voice has four wordings of everything, and each fight picks its own.

use crate::model::Fighter;

pub const VOICES: [&str; 5] = ["Yoda", "Gollum", "Dr. Rockso", "Scooby-Doo", "Wayne"];

/// The voice Wayne replaced, and Wayne: settings saved before the swap still name the old one.
pub const OLD_VOICE: (&str, &str) = ("Daffy Duck", "Wayne");

/// How many ways each voice says each thing: a fight picks one (see `variant`), so chat doesn't see the same line
/// every time the same reason comes up.
const VARIANTS: usize = 4;

/// The reason in each voice, in VOICES order, four ways each.
fn reason_lines(key: &str) -> [[&'static str; VARIANTS]; 5] {
    match key {
        "atk" => [
            ["Hits harder, it does.", "Strong, its blows are.", "Heavy, its strikes land.", "Much power in its attacks, there is."],
            [
                "Hits harder, it does, yesss.",
                "Big nasty bites it has, precious.",
                "Smashes and crushes, it does!",
                "Hurts, it does, hurts so much, gollum.",
            ],
            [
                "Hits harder than a drum solo, baby!",
                "Packs a punch like a power chord!",
                "Hits like the bass drop at a stadium show!",
                "Heavier than a metal record, baby!",
            ],
            ["Rit hits ruge!", "Rit rits rard!", "Rig rits, Raggy!", "Ruh! Rit's rong!"],
            ["Hits like a street-hockey slapshot!", "Hits hard. Schwing!", "Big hits, and that's no lie!", "Hits hard. We're not worthy!"],
        ],
        "hp" => [
            ["More life in it, there is.", "Long, it will last.", "Deep, its well of health runs.", "Outlast the other, it will."],
            [
                "So much juicy life in it, precious.",
                "Lasts and lasts, it does.",
                "Won't fall down, no, not for ages.",
                "Lots of life, lots, yesss.",
            ],
            [
                "More stamina than a three-hour encore!",
                "Lasts longer than a prog rock song!",
                "More life than a farewell tour that never ends!",
                "Keeps going like a rock and roll legend!",
            ],
            ["Rit's got rots of HP!", "Rit rasts rorever!", "Ruge HP, ruh-huh!", "Rit ron't ro rown!"],
            [
                "More HP than a Mirthmobile road trip!",
                "Tons of HP. Excellent!",
                "It won't go down. Way!",
                "It'll outlast a cable-access marathon!",
            ],
        ],
        "def" => [
            ["Tough to break, it is.", "Hard to hurt, this one is.", "Like stone, its hide is.", "Shrug off blows, it can."],
            [
                "Tough skin, too tough for nasty biteses.",
                "Hard shell, can't hurt it, can't!",
                "Tough, tough like old rocks.",
                "Biteses bounce off it, precious.",
            ],
            [
                "Tough as a stack of Marshall amps, baby!",
                "Harder than a road case!",
                "Built like a tour bus!",
                "Tougher than a roadie at load-out!",
            ],
            ["Rit's too rough to rite!", "Rard rell, Raggy!", "Ran't rurt rit!", "Rough ras rails!"],
            [
                "Tough as a hockey goalie, dude!",
                "Tougher than a day-old donut!",
                "Hard to crack, and that's no lie!",
                "Takes hits like a champ. Excellent!",
            ],
        ],
        "types" => [
            [
                "The types, on its side they are.",
                "Strong against its foe, its element is.",
                "With it, the types are.",
                "Favour it, the elements do.",
            ],
            [
                "The types loves it, they does.",
                "The types hates the other one, yesss.",
                "Types is on our side, precious.",
                "Clever types, sneaky types, ours!",
            ],
            [
                "The types are rockin' its way!",
                "The types are in perfect harmony!",
                "Type advantage turned up to eleven!",
                "The types are playing its song, baby!",
            ],
            ["Rype advantage, ruh-huh!", "Rypes are on rit's ride!", "Rood rypes, Raggy!", "Rit's got the right rype!"],
            [
                "The types are totally on its side. Excellent!",
                "Type edge. Schwing!",
                "The types are with it, and that's no lie!",
                "The types say party on!",
            ],
        ],
        "speed" => [
            ["Swift, its attacks are.", "Quick, it is. Very quick.", "Strike first, it will.", "Faster than its foe, it moves."],
            [
                "Quick, quick it strikes, gollum.",
                "Fast like fishes, yesss.",
                "Strikes first, before the nasty one sees.",
                "Quick it is, so quick, precious.",
            ],
            [
                "Shreds faster than a guitar solo!",
                "Faster than a speed metal riff!",
                "Quicker than a double kick drum!",
                "Moves like a stage dive, baby!",
            ],
            ["Rit's ruper rast!", "Rast ras a rhost!", "Room! Rery rast!", "Rit runs raster ran me!"],
            ["Way faster, dude!", "Quick. Schwing!", "Faster than a street-hockey breakaway!", "Faster than you can yell \"Car!\""],
        ],
        "hidden" => [
            ["Hidden moves, it has.", "Secrets, it keeps.", "Unseen, its true power is.", "More than you see, there is."],
            [
                "Secret tricksies it has, hidden ones.",
                "Hides its moves, sneaky, sneaky.",
                "Secrets, precious, it has secrets!",
                "Hidden tricks, we knows, we knows.",
            ],
            [
                "Got secret riffs nobody's heard!",
                "Got an unreleased B-side!",
                "Hiding a secret encore, baby!",
                "Got tricks like a backstage pass!",
            ],
            ["Rit's got recret roves!", "Ridden ricks, Raggy!", "Rystery roves!", "Recret roves, ruh-roh!"],
            [
                "Secret moves? Schwing!",
                "Got hidden moves, and that's no lie!",
                "Hidden moves. Exsqueeze me?",
                "Secret tricks, dude. Excellent!",
            ],
        ],
        "species" => [
            [
                "Won much before, its kind has.",
                "Strong, the record of its kind is.",
                "Many battles, its kind has won.",
                "Trust its kind's history, I do.",
            ],
            [
                "Its kind wins and wins, they do.",
                "Its kind always wins, precious.",
                "We remembers its kind winning, yesss.",
                "Strong kind, winning kind.",
            ],
            [
                "Its kind's got gold records!",
                "Its kind keeps topping the charts!",
                "Its kind sells out every show!",
                "Its kind's in the hall of fame, baby!",
            ],
            ["Rit rins a rot!", "Rits rind rins!", "Rig rinner rind!", "Rits rind's got a rood record!"],
            [
                "Its kind wins more than we're worthy of!",
                "Its kind's record is excellent!",
                "Its kind wins a lot. Party on!",
                "Its kind's a total champ, dude!",
            ],
        ],
        "h2h" => [
            ["Beaten this foe before, it has.", "Its foe, it knows well.", "Won this matchup before, it has.", "History, on its side is."],
            [
                "Beat this one before, we remembers.",
                "It beat the nasty one before, yesss.",
                "Won before, it will again, precious.",
                "We remembers last time, gollum.",
            ],
            [
                "Already played this crowd and killed it!",
                "Beat this one before, like a greatest hit!",
                "Rocked this foe before, baby!",
                "Played this gig before and won!",
            ],
            ["Reat rit refore!", "Ron refore, Raggy!", "Rit remembers rinning!", "Reat rat rone refore!"],
            [
                "Beat this dude before. Way!",
                "Already beat this one. Excellent!",
                "Won this matchup before, and that's no lie!",
                "Beat it before. It'll do it again, shyeah!",
            ],
        ],
        _ => [
            ["Even, the stats are.", "Balanced, these two are.", "Little between them, there is.", "Twins in strength, they are."],
            ["Same and same they looks, precious.", "Can't tell them apart, can't!", "Even, even, nasty even.", "Both the same, tricksy."],
            [
                "Dead-even battle of the bands!",
                "Both bands sound the same, baby!",
                "A split decision from the judges!",
                "Same volume, same crowd!",
            ],
            ["Ruh-roh, rit's rose!", "Rame rame!", "Ri ran't rell!", "Rery rose, Raggy!"],
            ["Stats are dead even, dude.", "Totally even. Way? Way.", "Even stats. Game on!", "No edge, and that's no lie."],
        ],
    }
}

/// Each voice's line around the reason, by confidence band (80%+, 65%+, 55%+, closer), four ways each. `{pal}` is the
/// favourite, `{PAL}` the same in capitals, `{foe}` the other, `{why}` the reason and `{pct}` the chance; the
/// closest band gives no reason.
const FRAMES: [[[&str; VARIANTS]; 4]; 5] = [
    [
        [
            "Win, {pal} will. {why} ({pct})",
            "Certain, I am. {pal} it is. {why} ({pct})",
            "Strong with {pal}, the Force is. {why} ({pct})",
            "Fall to {pal}, {foe} will. {why} ({pct})",
        ],
        [
            "Favoured, {pal} is. {why} ({pct})",
            "{pal}, I would choose. {why} ({pct})",
            "Bet on {pal}, you should. {why} ({pct})",
            "The better pal, {pal} is. {why} ({pct})",
        ],
        [
            "Toward {pal}, lean I do. {why} Close, it is. ({pct})",
            "{pal}, perhaps. {why} Certain, I am not. ({pct})",
            "Slight, {pal}'s edge is. {why} ({pct})",
            "Hmm. {pal}, I sense. {why} Clouded, the rest is. ({pct})",
        ],
        [
            "Clouded, this fight is. {pal}, perhaps. ({pct})",
            "Difficult to see, the future is. {pal}, maybe. ({pct})",
            "A coin toss, this fight is. {pal}, I guess. ({pct})",
            "Know, I do not. {pal}, if choose I must. ({pct})",
        ],
    ],
    [
        [
            "{pal} wins it, precious, yesss! {why} ({pct})",
            "{pal} wins, and {foe} loses, gollum! {why} ({pct})",
            "Our precious {pal} wins, yesss! {why} ({pct})",
            "{pal}! Sure we are, sure! {why} ({pct})",
        ],
        [
            "We bets on {pal}, we does. {why} ({pct})",
            "{pal}, precious, we likes {pal}. {why} ({pct})",
            "{pal} is the one, yesss. {why} ({pct})",
            "Bet on {pal}, it says, my precious. {why} ({pct})",
        ],
        [
            "Maybe {pal}, precious... maybe. {why} ({pct})",
            "{pal}? Not sure, not sure, gollum. {why} ({pct})",
            "We thinks {pal}, but tricksy it is. {why} ({pct})",
            "Little bit {pal}, little bit. {why} ({pct})",
        ],
        [
            "Tricksy fight, nasty and close. {pal}, perhapses? ({pct})",
            "Can't see, precious, can't see! {pal}, maybe? ({pct})",
            "Nasty close, gollum. {pal}? Who knows. ({pct})",
            "Riddles, all riddles. {pal}, perhapses. ({pct})",
        ],
    ],
    [
        [
            "Dr. Rockso, the rock and roll clown, says {PAL}! {why} Rock and roll! ({pct})",
            "{PAL} headlines tonight, baby! {why} ({pct})",
            "{foe} is just the opening act! {pal} rocks! {why} ({pct})",
            "Dr. Rockso guarantees {pal}! {why} Rock and roll, baby! ({pct})",
        ],
        [
            "Dr. Rockso's backing {pal}! {why} ({pct})",
            "{pal} gets Dr. Rockso's vote, baby! {why} ({pct})",
            "Turn it up for {pal}! {why} ({pct})",
            "{pal}'s got the crowd! {why} ({pct})",
        ],
        [
            "Dr. Rockso's leaning {pal}... like a guitarist mid-solo! {why} ({pct})",
            "{pal}, maybe, baby. {why} Still tuning up though! ({pct})",
            "Dr. Rockso hears {pal}, faintly! {why} ({pct})",
            "Soundcheck says {pal}... ish. {why} ({pct})",
        ],
        [
            "Dr. Rockso can't call this one, baby. {pal}, maybe? It's a coin toss in a mosh pit! ({pct})",
            "Too loud to hear a winner, baby! {pal}, maybe? ({pct})",
            "A battle of the bands with no judges! {pal}? ({pct})",
            "Dr. Rockso's guessing {pal}, baby. Don't quote the clown! ({pct})",
        ],
    ],
    [
        [
            "Ruh-roh, {foe}! {pal} rins! {why} Scooby-Dooby-Doo! ({pct})",
            "{pal} rins! Rooby Racks on rit! {why} ({pct})",
            "Rikes! {pal} all ray! {why} ({pct})",
            "Rooby's rure: {pal}! {why} Scooby-Dooby-Doo! ({pct})",
        ],
        [
            "Rooby rets on {pal}! {why} ({pct})",
            "{pal}, Raggy! {why} ({pct})",
            "Rooby rikes {pal}! {why} ({pct})",
            "Rooby Racks on {pal}! {why} ({pct})",
        ],
        [
            "Rmm... {pal}, raybe? {why} ({pct})",
            "Ruh... {pal}? {why} Ri'm rot rure! ({pct})",
            "Raybe {pal}, Raggy. {why} ({pct})",
            "Rikes, {pal}, ri rink? {why} ({pct})",
        ],
        [
            "Ruh-roh, rit's a rystery! {pal}, raybe? ({pct})",
            "Rikes! Roo rose to rall! {pal}? ({pct})",
            "Ri ron't row, Raggy! {pal}, raybe? ({pct})",
            "Rystery Rachine ran't rell! {pal}? ({pct})",
        ],
    ],
    [
        [
            "Party on! {pal} wins! {why} Excellent! ({pct})",
            "{pal}! We're not worthy! {why} ({pct})",
            "{pal} takes it. {foe} wins... NOT! {why} ({pct})",
            "Schwing! {pal} all the way! {why} ({pct})",
        ],
        [
            "We're backing {pal}, and that's no lie. {why} ({pct})",
            "Party on, {pal}! {why} ({pct})",
            "{pal}, dude. {why} ({pct})",
            "Game on, and it's {pal}! {why} ({pct})",
        ],
        [
            "Leaning {pal}... maybe. {why} Or not. ({pct})",
            "{pal}, probably. {why} Shyeah, maybe. ({pct})",
            "Kinda {pal}. {why} Not totally sure, dude. ({pct})",
            "{pal} by a hair. {why} ({pct})",
        ],
        [
            "{pal} is a lock... NOT! Coin flip, dude. ({pct})",
            "Way too close. {pal}? Way? No way! ({pct})",
            "{pal}, maybe. Shyeah, as if anyone knows. ({pct})",
            "Total coin flip. {pal}, I guess. Party on anyway! ({pct})",
        ],
    ],
];

/// The favourite's single biggest advantage, as a reason key.
pub fn reason(me: &Fighter, op: &Fighter, edge_moves: usize, rate_me: f64, rate_op: f64, p_h2h_me: f64) -> &'static str {
    let edges = [
        (me.atk / op.atk, "atk"),
        (me.hp / op.hp, "hp"),
        (me.def / op.def, "def"),
        (1.0 + 0.15 * edge_moves as f64, "types"),
        (me.speed, "speed"),
        (me.hidden_boost, "hidden"),
        (rate_me / rate_op.max(0.01), "species"),
        (0.5 + p_h2h_me, "h2h"),
    ];
    let best = edges.iter().fold(edges[0], |a, b| if b.0 > a.0 { *b } else { a });
    if best.0 > 1.05 {
        best.1
    } else {
        "even"
    }
}

/// Scooby-Doo speech: swap each word's leading consonants for R (Llamatodd -> Ramatodd, Arsox -> Rarsox).
pub fn scoobify(name: &str) -> String {
    name.split_whitespace()
        .map(|w| {
            let rest: String = w.chars().skip_while(|c| !"aeiouAEIOU".contains(*c)).collect();
            if rest.len() < w.len() {
                format!("R{}", rest.to_lowercase())
            } else {
                format!("R{}", w.to_lowercase())
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// All five chat lines, in VOICES order. `p` is the favourite's chance. The same fight always gets the same wording
/// (the tray and the main window agree, and a line doesn't change while the chance moves within a band); another
/// fight gets other wording.
pub fn lines(pal: &str, foe: &str, p: f64, reason_key: &str) -> [String; 5] {
    let pct = format!("{}%", (p * 100.0).round());
    let reasons = reason_lines(reason_key);
    let band = if p >= 0.8 {
        0
    } else if p >= 0.65 {
        1
    } else if p >= 0.55 {
        2
    } else {
        3
    };
    let seed = fnv1a(&format!("{pal}|{foe}"));
    std::array::from_fn(|v| {
        // Scooby says the names his way
        let (pal, foe) = if VOICES[v] == "Scooby-Doo" { (scoobify(pal), scoobify(foe)) } else { (pal.to_string(), foe.to_string()) };
        FRAMES[v][band][variant(seed, 2 * v)]
            .replace("{why}", reasons[v][variant(seed, 2 * v + 1)])
            .replace("{PAL}", &pal.to_uppercase())
            .replace("{pal}", &pal)
            .replace("{foe}", &foe)
            .replace("{pct}", &pct)
    })
}

/// Which of the `VARIANTS` wordings the `n`th choice of a fight takes, from its `seed`.
fn variant(seed: u64, n: usize) -> usize {
    (seed >> (3 * n)) as usize % VARIANTS
}

/// A hash that stays the same across builds and computers (std's hasher doesn't promise that), so two computers word
/// a fight alike.
fn fnv1a(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

#[cfg(test)]
mod tests {
    use super::*;

    const REASONS: [&str; 9] = ["atk", "hp", "def", "types", "speed", "hidden", "species", "h2h", "even"];

    #[test]
    fn every_voice_says_the_pick_and_the_chance() {
        for p in [0.83, 0.7, 0.6, 0.51] {
            for key in REASONS {
                for (pal, foe) in [("Chillet Lux", "Chikipi Ryu"), ("Anubis", "Jetragon"), ("Lamball", "Grizzbolt")] {
                    let l = lines(pal, foe, p, key);
                    for (v, line) in l.iter().enumerate() {
                        let name = if VOICES[v] == "Scooby-Doo" { scoobify(pal) } else { pal.to_string() };
                        assert!(line.to_lowercase().contains(&name.to_lowercase()), "{line}");
                        assert!(line.ends_with(&format!("({}%)", (p * 100.0).round())), "{line}");
                        assert!(!line.contains('{'), "a placeholder left: {line}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_fight_keeps_its_wording_and_others_vary() {
        let worded = |p: f64| lines("Chillet Lux", "Chikipi Ryu", p, "atk").map(|l| l.replace(&format!("({}%)", (p * 100.0).round()), ""));
        assert_eq!(worded(0.83), worded(0.86), "the chance moving within a band keeps the wording");
        let pals = ["Anubis", "Jetragon", "Lamball", "Grizzbolt", "Penking", "Direhowl", "Suzaku", "Orserk", "Lyleen", "Quivern"];
        for (v, name) in VOICES.iter().enumerate() {
            let said: std::collections::BTreeSet<String> =
                pals.iter().flat_map(|a| pals.iter().map(move |b| lines(a, b, 0.83, "atk")[v].clone())).collect();
            assert!(said.len() >= 8, "{} says much the same every fight: {said:?}", name);
        }
    }

    #[test]
    fn every_reason_and_frame_is_different() {
        for (v, name) in VOICES.iter().enumerate() {
            for key in REASONS {
                let r = reason_lines(key)[v];
                assert_eq!(r.iter().collect::<std::collections::BTreeSet<_>>().len(), VARIANTS, "{key} in {name}");
            }
            for band in FRAMES[v] {
                assert_eq!(band.iter().collect::<std::collections::BTreeSet<_>>().len(), VARIANTS, "{name}");
            }
        }
    }

    #[test]
    fn scooby_says_names_his_way() {
        assert_eq!(scoobify("Arsox"), "Rarsox");
        assert_eq!(scoobify("Llamatodd"), "Ramatodd");
        assert!(lines("Chillet Lux", "Chikipi Ryu", 0.83, "atk")[3].contains("Rillet Rux"));
    }
}
