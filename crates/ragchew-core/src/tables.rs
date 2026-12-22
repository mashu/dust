//! What made-up stations are made of. A host that has its own, as Dust has,
//! passes [`crate::Station`]s it built itself and never comes here.

pub(crate) struct Country {
    /// Hours ahead of UTC.
    pub utc: i32,
    pub prefixes: &'static [&'static str],
    pub names: &'static [&'static str],
    pub towns: &'static [&'static str],
}

pub(crate) struct Rig {
    pub name: &'static str,
    pub powers: &'static [&'static str],
}

/// The library keeps no clock: what a made-up licence counts back from.
pub(crate) const THIS_YEAR: usize = 2026;

pub(crate) const FALLBACK: Country = Country {
    utc: 1,
    prefixes: &["DL"],
    names: &["HANS"],
    towns: &["BERLIN"],
};

/// The women's names among the operators below.
pub(crate) const YL_NAMES: &[&str] = &[
    "ANIA", "EWA", "UTE", "HELGA", "SUE", "CAROL", "KARIN", "LIISA", "INGRID", "JANA", "EVA",
    "MARIE", "PAOLA", "CARMEN", "LINDA", "NANCY", "YUKI",
];

pub(crate) const COUNTRIES: &[Country] = &[
    Country {
        utc: 1,
        prefixes: &["SP", "SQ", "SO"],
        names: &[
            "JAN",
            "MAREK",
            "ADAM",
            "PIOTR",
            "TOMEK",
            "KRZYSZTOF",
            "ANIA",
            "EWA",
        ],
        towns: &[
            "WARSAW", "KRAKOW", "GDANSK", "POZNAN", "LODZ", "LUBLIN", "WROCLAW",
        ],
    },
    Country {
        utc: 1,
        prefixes: &["DL", "DJ", "DK", "DF"],
        names: &[
            "HANS", "KLAUS", "PETER", "JUERGEN", "WOLFGANG", "UTE", "HELGA",
        ],
        towns: &[
            "BERLIN", "HAMBURG", "MUNICH", "COLOGNE", "DRESDEN", "BREMEN",
        ],
    },
    Country {
        utc: 0,
        prefixes: &["G", "M", "2E"],
        names: &["JOHN", "DAVE", "ALAN", "PETE", "MIKE", "SUE", "CAROL"],
        towns: &["LONDON", "LEEDS", "YORK", "BRISTOL", "NORWICH", "EXETER"],
    },
    Country {
        utc: 1,
        prefixes: &["SM", "SA", "SK"],
        names: &["ANDERS", "LARS", "ERIK", "SVEN", "BENGT", "KARIN"],
        towns: &[
            "STOCKHOLM",
            "GOTEBORG",
            "MALMO",
            "UPPSALA",
            "KIRUNA",
            "UMEA",
        ],
    },
    Country {
        utc: 2,
        prefixes: &["OH", "OG"],
        names: &["JARI", "PEKKA", "TIMO", "MATTI", "LIISA"],
        towns: &["HELSINKI", "TURKU", "OULU", "TAMPERE"],
    },
    Country {
        utc: 1,
        prefixes: &["LA", "LB"],
        names: &["OLE", "BJORN", "KNUT", "INGRID"],
        towns: &["OSLO", "BERGEN", "TROMSO", "STAVANGER"],
    },
    Country {
        utc: 1,
        prefixes: &["OK", "OL"],
        names: &["JIRI", "PAVEL", "PETR", "JANA"],
        towns: &["PRAHA", "BRNO", "OSTRAVA", "PLZEN"],
    },
    Country {
        utc: 1,
        prefixes: &["HA", "HG"],
        names: &["LASZLO", "ISTVAN", "ZOLTAN", "EVA"],
        towns: &["BUDAPEST", "DEBRECEN", "SZEGED"],
    },
    Country {
        utc: 1,
        prefixes: &["F"],
        names: &["JEAN", "MICHEL", "PIERRE", "MARIE"],
        towns: &["PARIS", "LYON", "NANTES", "TOULOUSE"],
    },
    Country {
        utc: 1,
        prefixes: &["I", "IK", "IZ"],
        names: &["MARIO", "LUCA", "GINO", "PAOLA"],
        towns: &["ROMA", "MILANO", "TORINO", "NAPOLI"],
    },
    Country {
        utc: 1,
        prefixes: &["EA"],
        names: &["JOSE", "PACO", "JUAN", "CARMEN"],
        towns: &["MADRID", "SEVILLA", "VALENCIA", "BILBAO"],
    },
    Country {
        utc: -6,
        prefixes: &["K", "W", "N", "AA", "KB", "WB"],
        names: &["BOB", "JIM", "BILL", "TOM", "RAY", "LINDA", "NANCY"],
        towns: &[
            "DENVER", "BOSTON", "DALLAS", "AUSTIN", "SEATTLE", "NEW YORK", "CHICAGO",
        ],
    },
    Country {
        utc: -5,
        prefixes: &["VE", "VA"],
        names: &["GARY", "DOUG", "RON", "JEAN"],
        towns: &["TORONTO", "OTTAWA", "CALGARY", "HALIFAX"],
    },
    Country {
        utc: 9,
        prefixes: &["JA", "JH", "JR"],
        names: &["TARO", "HIRO", "KENJI", "YUKI"],
        towns: &["TOKYO", "OSAKA", "KYOTO", "NAGOYA"],
    },
    Country {
        utc: 10,
        prefixes: &["VK"],
        names: &["BRUCE", "COLIN", "GRAEME", "JAN"],
        towns: &["SYDNEY", "PERTH", "MELBOURNE", "HOBART"],
    },
];

const QRP: &[&str] = &["5W", "5W", "3W", "10W"];
const BAREFOOT: &[&str] = &["100W", "100W", "50W", "80W"];
const AMP: &[&str] = &["100W", "400W", "500W"];

pub(crate) const RIGS: &[Rig] = &[
    Rig {
        name: "IC7300",
        powers: BAREFOOT,
    },
    Rig {
        name: "IC705",
        powers: QRP,
    },
    Rig {
        name: "FT991A",
        powers: BAREFOOT,
    },
    Rig {
        name: "FT817",
        powers: QRP,
    },
    Rig {
        name: "FT891",
        powers: BAREFOOT,
    },
    Rig {
        name: "FTDX10",
        powers: BAREFOOT,
    },
    Rig {
        name: "KX2",
        powers: QRP,
    },
    Rig {
        name: "KX3",
        powers: QRP,
    },
    Rig {
        name: "K3",
        powers: AMP,
    },
    Rig {
        name: "K4",
        powers: AMP,
    },
    Rig {
        name: "TS590",
        powers: BAREFOOT,
    },
    Rig {
        name: "TS480",
        powers: BAREFOOT,
    },
    Rig {
        name: "FLEX6400",
        powers: AMP,
    },
    Rig {
        name: "QMX",
        powers: QRP,
    },
    Rig {
        name: "HOMEBREW",
        powers: QRP,
    },
];

pub(crate) const ANTENNAS: &[&str] = &[
    "DIPOLE",
    "DIPOLE UP 10M",
    "DIPOLE 10 MH",
    "EFHW",
    "EFHW UP 8M",
    "EFHW 8 MH",
    "G5RV",
    "VERTICAL",
    "VERTICAL ON ROOF",
    "3 EL YAGI",
    "LONG WIRE",
    "DELTA LOOP",
    "MAGLOOP",
    "ZEPP",
];

pub(crate) const WEATHER: &[&str] = &[
    "SUNNY 12C",
    "SUNNY ES WARM 24C",
    "CLDY 5C",
    "CLDY ES WINDY 8C",
    "RAIN 9C",
    "SNOW 1C",
    "FOG 3C",
    "OVERCAST 10C",
    "CLEAR ES COLD 2C",
    "HOT 31C",
];

pub(crate) const JOBS: &[&str] = &[
    "ENGR",
    "TEACHER",
    "DOCTOR",
    "RETIRED",
    "RETIRED ENGR",
    "FARMER",
    "STUDENT",
    "PROGRAMMER",
    "ELECTRICIAN",
    "PILOT",
    "NURSE",
];

pub(crate) const KEYS: &[&str] = &[
    "BENCHER",
    "BEGALI",
    "VIBROPLEX BUG",
    "OLD BUG",
    "J38",
    "KENT",
    "CWMORSE",
    "HOMEBREW PADDLE",
];

pub(crate) const QSL: &[&str] = &[
    "BURO",
    "LOTW",
    "EQSL",
    "DIRECT",
    "DIRECT WID SASE",
    "CBA",
    "QRZ",
];
