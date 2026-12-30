//! What the made-up apps are about: eight trades with their words, tools, handbooks and house rules.

/// What the values of a field look like.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Form {
    /// A day to come, and one that is over.
    Date,
    Past,
    Time,
    Money,
    /// A place, such as `C-14`.
    Place,
    Count,
    /// From 0 to 100.
    Percent,
    Version,
    Phone,
    OneOf(&'static [&'static str]),
}

/// How the tool that changes something wants to know how much.
pub struct Amount {
    pub field: &'static str,
    /// The unit in which people speak, and the one that the tool takes.
    pub said: &'static str,
    pub taken: &'static str,
    pub ratio: u32,
    pub most: u32,
}

/// The tool that does what people ask for.
pub struct Act {
    pub tool: &'static str,
    pub about: &'static str,
    /// `{n}` is how much, `{name}` for what and `{choice}` one of the choices.
    pub ask: &'static str,
    /// Words that only this wish has.
    pub cue: &'static str,
    pub amount: Amount,
    pub choice: (&'static str, &'static [&'static str]),
}

pub struct Domain {
    pub intro: &'static str,
    /// One of the things that the tools know.
    pub thing: &'static str,
    pub things: &'static str,
    /// Beginning of the ids. Nothing if they are paths.
    pub prefix: &'static str,
    pub names: [&'static str; 10],
    pub fields: [(&'static str, Form); 7],
    /// The field by which lists are grouped, and its values.
    pub group: (&'static str, &'static [&'static str]),
    pub act: Act,
    /// What the system prompt says about the house itself.
    pub house: [(&'static str, &'static str); 3],
    /// A subject of the handbook, and what it says about it. `{}` is a number.
    pub handbook: [(&'static str, &'static str); 5],
    pub procedure: (&'static str, [&'static str; 6]),
    pub rules: [&'static str; 3],
    pub remarks: [&'static str; 4],
}

impl Domain {
    pub fn find_tool(&self) -> String {
        format!("find_{}", self.thing)
    }

    pub fn read_tool(&self) -> String {
        format!("get_{}", self.thing)
    }

    pub fn list_tool(&self) -> String {
        format!("list_{}", self.things)
    }

    pub fn change_tool(&self) -> String {
        format!("update_{}", self.thing)
    }

    pub fn id_field(&self) -> String {
        if self.prefix.is_empty() { "path".to_owned() } else { format!("{}_id", self.thing) }
    }
}

pub const DOMAINS: [Domain; 8] = [
    Domain {
        intro: "You are the front desk assistant of the Lindenhof veterinary clinic.",
        thing: "patient",
        things: "patients",
        prefix: "VP",
        names: [
            "Bello Hartmann",
            "Mina Okafor",
            "Zoë Lindqvist",
            "Pünktchen Weber",
            "Rufus Tanaka",
            "Luna Moretti",
            "Sammy O'Dowd",
            "Käthe Brandt",
            "Oskar Nilsen",
            "Tiger Pohl",
        ],
        fields: [
            ("next_visit", Form::Date),
            ("visit_time", Form::Time),
            ("open_balance", Form::Money),
            ("treatment_room", Form::Place),
            ("vaccination_date", Form::Past),
            ("vet", Form::OneOf(&["Dr. Sommer", "Dr. Adeyemi", "Dr. Kovács", "Dr. Reyes"])),
            ("chip_number", Form::Count),
        ],
        group: ("ward", &["north ward", "south ward", "day clinic"]),
        act: Act {
            tool: "book_visit",
            about: "Books a visit for a patient.",
            ask: "Please book a visit of {n} hours for {name} in the {choice} room.",
            cue: "book a visit",
            amount: Amount { field: "duration", said: "hours", taken: "minutes", ratio: 60, most: 4 },
            choice: ("room_type", &["standard", "surgery", "quiet"]),
        },
        house: [
            ("emergency line", "030 5550 141"),
            ("front door code", "4471"),
            ("visiting hours", "15:00 to 17:30"),
        ],
        handbook: [
            ("late arrivals", "Owners who come more than {} minutes late get a new appointment."),
            ("cancelled visits", "A visit can be cancelled free of charge up to {} hours before it."),
            ("fasting before surgery", "Dogs and cats get no food for {} hours before surgery."),
            ("lab samples", "Blood samples stay in the fridge for at most {} hours."),
            ("boarding", "A boarding cage is cleaned every {} hours."),
        ],
        procedure: (
            "admitting an emergency",
            [
                "weigh the animal",
                "put on the wristband",
                "page the vet on duty",
                "open an emergency file",
                "take a deposit",
                "call the owner's insurance",
            ],
        ),
        rules: [
            "Do not give medical advice; offer a call from the vet instead.",
            "Patients are animals. Their owners are the people who write to you.",
            "Mention the vet by name only if somebody asks for them.",
        ],
        remarks: [
            "Owner prefers calls in the morning.",
            "Nervous around other dogs, use the side entrance.",
            "Insurance form was sent on paper.",
            "Eats only the food that the owner brings.",
        ],
    },
    Domain {
        intro: "You are the service assistant of Speiche 9, a workshop that repairs bicycles.",
        thing: "order",
        things: "orders",
        prefix: "RO",
        names: [
            "Tomasz Lewandowski",
            "Aylin Şahin",
            "Greta Vogt",
            "Marek Dvořák",
            "Joanna Whitfield",
            "Björn Aalto",
            "Priya Raman",
            "Colette Dubois",
            "Hannes Krüger",
            "Eskil Thorsen",
        ],
        fields: [
            ("pickup_date", Form::Date),
            ("pickup_time", Form::Time),
            ("repair_price", Form::Money),
            ("rack", Form::Place),
            ("mechanic", Form::OneOf(&["Selma", "Tariq", "Wanda", "Ilja"])),
            ("frame_number", Form::Count),
            ("phone_number", Form::Phone),
        ],
        group: ("station", &["wheel station", "brake station", "paint shop"]),
        act: Act {
            tool: "reserve_stand",
            about: "Reserves a repair stand for an order.",
            ask: "Please reserve a stand for {n} hours for the order of {name}, a {choice} one.",
            cue: "reserve a stand",
            amount: Amount { field: "length", said: "hours", taken: "minutes", ratio: 60, most: 6 },
            choice: ("stand_type", &["fixed", "mobile", "heavy"]),
        },
        house: [
            ("shop phone", "040 5550 882"),
            ("storage code", "7713"),
            ("opening hours", "09:30 to 18:15"),
        ],
        handbook: [
            ("storage fees", "Bikes that nobody picks up cost EUR {} for each week."),
            ("test rides", "A test ride may take at most {} minutes."),
            ("brake fluid", "Opened brake fluid is thrown away after {} days."),
            ("loan bikes", "A loan bike is free for the first {} days."),
            ("torque of the stem", "The bolts of the stem are tightened with {} newton metres."),
        ],
        procedure: (
            "handing over a bike",
            [
                "check the brakes",
                "pump up the tyres",
                "wipe the frame",
                "print the invoice",
                "note the mileage",
                "hand out the second key",
            ],
        ),
        rules: [
            "Prices include tax unless the order says otherwise.",
            "Never promise a day for a part that has not arrived.",
            "Refer complaints to the person who runs the workshop.",
        ],
        remarks: [
            "Customer brings own pedals.",
            "Rear light was loose at the check-in.",
            "Wants the old chain back.",
            "Paid the last invoice in cash.",
        ],
    },
    Domain {
        intro: "You are the help desk of the Westermoor public library.",
        thing: "title",
        things: "titles",
        prefix: "BK",
        names: [
            "The Salt Road",
            "Winter in Kraków",
            "A Field Guide to Moss",
            "The Glass Harbour",
            "Nine Bridges",
            "The Beekeeper's Atlas",
            "Letters from Tromsø",
            "Small Engines Explained",
            "The Orchard Wall",
            "Night Trains",
        ],
        fields: [
            ("due_date", Form::Date),
            ("shelf", Form::Place),
            ("replacement_price", Form::Money),
            ("inventory_number", Form::Count),
            ("borrower", Form::OneOf(&["R. Castellan", "I. Fuentes", "M. Haddad", "P. Sørensen"])),
            ("inspection_date", Form::Past),
            ("cover", Form::OneOf(&["paperback", "hardcover", "cloth binding", "spiral binding"])),
        ],
        group: ("branch", &["main branch", "harbour branch", "bus library"]),
        act: Act {
            tool: "extend_loan",
            about: "Extends the loan of a title.",
            ask: "Please extend the loan of {name} by {n} weeks and send a {choice} reminder.",
            cue: "extend the loan",
            amount: Amount { field: "extra_time", said: "weeks", taken: "days", ratio: 7, most: 5 },
            choice: ("reminder", &["mail", "phone", "letter"]),
        },
        house: [
            ("renewal line", "0451 5550 30"),
            ("wifi password", "moor-2291"),
            ("reading room hours", "10:00 to 19:45"),
        ],
        handbook: [
            ("late returns", "The fee starts {} days after the due date."),
            ("reservations", "A reserved title waits at the desk for {} days."),
            ("loans to schools", "A school can borrow up to {} titles at a time."),
            ("damaged books", "Books with more than {} loose pages go to the bindery."),
            ("group visits", "Groups of more than {} people have to book ahead."),
        ],
        procedure: (
            "registering a donation",
            [
                "check for mould",
                "stamp the first page",
                "scan the barcode",
                "choose a shelf",
                "write the thank-you card",
                "add it to the catalogue",
            ],
        ),
        rules: [
            "Do not tell anybody what other people have borrowed in the past.",
            "Recommend at most three titles at a time.",
            "Titles are written without quotation marks.",
        ],
        remarks: [
            "Spine was repaired once.",
            "Large print copy is on order.",
            "Donated by the reading circle.",
            "Dust jacket is missing.",
        ],
    },
    Domain {
        intro: "You are the stock assistant of the Hafenkontor warehouse.",
        thing: "article",
        things: "articles",
        prefix: "AR",
        names: [
            "copper elbow 22 mm",
            "ball valve brass",
            "pipe clamp M8",
            "floor drain steel",
            "hemp sealing tape",
            "basin siphon white",
            "garden tap frostproof",
            "flange gasket DN50",
            "pressure gauge 10 bar",
            "expansion tank red",
        ],
        fields: [
            ("stock", Form::Count),
            ("bin", Form::Place),
            ("pallet_price", Form::Money),
            ("reorder_date", Form::Date),
            ("supplier", Form::OneOf(&["Rohr & Sohn", "Aquatek", "Baltic Fittings", "Nordmetall"])),
            ("shipping_weight", Form::Count),
            ("stocktaking_date", Form::Past),
        ],
        group: ("aisle", &["aisle A", "aisle F", "yard"]),
        act: Act {
            tool: "order_goods",
            about: "Orders more of an article.",
            ask: "Please order {n} boxes of {name}, {choice} delivery.",
            cue: "Please order",
            amount: Amount { field: "quantity", said: "boxes", taken: "pieces", ratio: 24, most: 9 },
            choice: ("delivery", &["normal", "express", "pallet"]),
        },
        house: [("dock phone", "0381 5550 77"), ("gate code", "9026"), ("loading hours", "06:00 to 14:45")],
        handbook: [
            ("goods receipt", "Deliveries are checked within {} hours."),
            ("pallet height", "Pallets are stacked to at most {} centimetres."),
            ("damaged goods", "Damage is reported to the supplier within {} days."),
            ("cold storage", "The gate of the cold store may stay open for {} seconds."),
            ("minimum orders", "Small customers order at least {} pieces."),
        ],
        procedure: (
            "closing the yard",
            [
                "count the forklifts",
                "lock the fuel cabinet",
                "switch off the scale",
                "close the south gate",
                "arm the alarm",
                "hang up the radio",
            ],
        ),
        rules: [
            "Quantities are pieces unless somebody says boxes.",
            "Do not name purchase prices to customers.",
            "If two articles have similar names, ask which one is meant.",
        ],
        remarks: [
            "New label since autumn.",
            "Box is heavier than it looks.",
            "Replaces an older article.",
            "Sold out twice last year.",
        ],
    },
    Domain {
        intro: "You are a coding agent that works in the repository of the Tidewatch platform.",
        thing: "service",
        things: "services",
        prefix: "",
        names: [
            "ingest-gateway",
            "billing-api",
            "tide-forecast",
            "alert-router",
            "map-tiles",
            "sensor-registry",
            "report-builder",
            "auth-proxy",
            "archive-worker",
            "web-console",
        ],
        fields: [
            ("listen_port", Form::Count),
            ("running_version", Form::Version),
            ("release_date", Form::Past),
            ("maintainer", Form::OneOf(&["lena", "oduya", "marcin", "sofie"])),
            ("memory_limit", Form::Count),
            ("backup_time", Form::Time),
            ("cpu_quota", Form::Percent),
        ],
        group: ("cluster", &["staging", "production", "edge"]),
        act: Act {
            tool: "schedule_job",
            about: "Schedules a job for a service.",
            ask: "Please schedule a job for {name} that may run for {n} minutes, with {choice} priority.",
            cue: "schedule a job",
            amount: Amount {
                field: "timeout",
                said: "minutes",
                taken: "milliseconds",
                ratio: 60_000,
                most: 9,
            },
            choice: ("priority", &["low", "normal", "high"]),
        },
        house: [
            ("deploy branch", "release/tide-7"),
            ("lint command", "just check-all"),
            ("review channel", "#tide-review"),
        ],
        handbook: [
            ("log retention", "Logs of the edge cluster are kept for {} days."),
            ("pull requests", "A pull request changes at most {} files."),
            ("feature flags", "A feature flag is removed after {} days."),
            ("health checks", "A service that does not answer for {} seconds is restarted."),
            ("test coverage", "New modules need a coverage of {} percent."),
        ],
        procedure: (
            "rolling back a release",
            [
                "pause the deploy queue",
                "tag the broken build",
                "restore the previous image",
                "replay the event log",
                "clear the edge cache",
                "write the incident note",
            ],
        ),
        rules: [
            "Do not change files that nobody asked you to change.",
            "Keep explanations short and name the file that you mean.",
            "Comments in code are written in English.",
        ],
        remarks: [
            "TODO: move to the new config loader",
            "keep in sync with deploy/values.yaml",
            "legacy name, do not rename",
            "see the notes of the last incident",
        ],
    },
    Domain {
        intro: "You are the travel assistant of Fernweh Reisen.",
        thing: "booking",
        things: "bookings",
        prefix: "FR",
        names: [
            "Jörg Brückner",
            "Amara Nwosu",
            "Lucía Ferrer",
            "Wim van Dijk",
            "Hélène Marchand",
            "Piotr Zieliński",
            "Noor Rahimi",
            "Daniel Fairweather",
            "Ingrid Solberg",
            "Mateus Carvalho",
        ],
        fields: [
            ("departure_date", Form::Date),
            ("departure_time", Form::Time),
            ("total_fare", Form::Money),
            ("gate", Form::Place),
            ("hotel", Form::OneOf(&["Hotel Miramar", "Pension Adler", "Casa Lume", "The Anchorage"])),
            ("return_date", Form::Date),
            ("ticket_number", Form::Count),
        ],
        group: ("tour", &["island tour", "city tour", "alpine tour"]),
        act: Act {
            tool: "hold_seats",
            about: "Holds the seats of a booking until the customer has decided.",
            ask: "Please hold the seats of {name} for {n} days, {choice} class.",
            cue: "hold the seats",
            amount: Amount { field: "hold_for", said: "days", taken: "hours", ratio: 24, most: 6 },
            choice: ("cabin", &["economy", "comfort", "business"]),
        },
        house: [
            ("night desk phone", "0800 5550 19"),
            ("partner code", "FERN-88"),
            ("office hours", "08:15 to 18:45"),
        ],
        handbook: [
            ("name changes", "A name can be changed until {} days before the departure."),
            ("extra luggage", "Each extra bag may weigh up to {} kilograms."),
            ("group discounts", "Groups of {} or more people get a discount."),
            ("missed connections", "We rebook for free if the delay was longer than {} minutes."),
            ("deposits", "The deposit is {} percent of the fare."),
        ],
        procedure: (
            "rebooking a flight",
            [
                "check the fare rules",
                "hold the new seat",
                "tell the customer the price",
                "cancel the old ticket",
                "send the new itinerary",
                "refund the seat fee",
            ],
        ),
        rules: [
            "Times are local times of the airport.",
            "Do not promise refunds; the back office decides about them.",
            "Mention the travel insurance only if somebody asks.",
        ],
        remarks: [
            "Window seat if possible.",
            "Travels with a guitar.",
            "Vegetarian meals requested.",
            "Passport was checked in the office.",
        ],
    },
    Domain {
        intro: "You are the assistant of the Birkenhain property management.",
        thing: "tenant",
        things: "tenants",
        prefix: "TN",
        names: [
            "Familie Osterkamp",
            "Dimitra Pappas",
            "Rasmus Kjær",
            "Yusuf Demir",
            "Clara Nyberg",
            "Benoît Lefèvre",
            "Martha Grünwald",
            "Oleksandr Bondar",
            "Fiona McAllister",
            "Kenji Moriyama",
        ],
        fields: [
            ("monthly_rent", Form::Money),
            ("move_in_date", Form::Past),
            ("meter_number", Form::Count),
            ("parking_space", Form::Place),
            ("deposit_paid", Form::Money),
            ("contact_phone", Form::Phone),
            ("caretaker", Form::OneOf(&["Mr. Albers", "Ms. Ngata", "Mr. Petrov", "Ms. Iyer"])),
        ],
        group: ("building", &["Riverside", "Harbour Court", "Mill Lane"]),
        act: Act {
            tool: "send_technician",
            about: "Sends a technician to a tenant.",
            ask: "Please send a technician to {name} for {n} hours, with {choice} urgency.",
            cue: "send a technician",
            amount: Amount { field: "planned_time", said: "hours", taken: "minutes", ratio: 60, most: 5 },
            choice: ("urgency", &["normal", "same-day", "immediate"]),
        },
        house: [
            ("heating hotline", "0221 5550 64"),
            ("bin store code", "3358"),
            ("caretaker hours", "07:30 to 12:15"),
        ],
        handbook: [
            ("rent arrears", "The first reminder goes out after {} days."),
            ("quiet hours", "Building work has to be announced {} days ahead."),
            ("lost keys", "A new key costs EUR {}."),
            ("subletting", "Subletting is allowed for at most {} weeks a year."),
            ("water damage", "Water damage is reported to the insurer within {} hours."),
        ],
        procedure: (
            "handing over a flat",
            [
                "read the meters",
                "photograph the walls",
                "test the smoke alarms",
                "count the keys",
                "sign the protocol",
                "change the name on the bell",
            ],
        ),
        rules: [
            "Do not discuss one tenant's affairs with another tenant.",
            "Rent amounts are without heating.",
            "Legal questions go to the office.",
        ],
        remarks: [
            "Has a dog.",
            "Prefers letters to mail.",
            "Balcony door sticks.",
            "Bicycle in the cellar, slot 4.",
        ],
    },
    Domain {
        intro: "You are the building assistant of the Kesselhaus arts centre.",
        thing: "room",
        things: "rooms",
        prefix: "KH",
        names: [
            "Foyer",
            "Blue Studio",
            "Rehearsal Hall",
            "Workshop West",
            "Gallery Two",
            "Café Königin",
            "Print Room",
            "Cloakroom",
            "Projection Booth",
            "Roof Terrace",
        ],
        fields: [
            ("lamp_level", Form::Percent),
            ("blind_position", Form::Percent),
            ("service_date", Form::Past),
            ("circuit", Form::Place),
            ("opening_time", Form::Time),
            ("sensor_number", Form::Count),
            ("steward", Form::OneOf(&["Paula", "Goran", "Mbali", "Tilda"])),
        ],
        group: ("floor", &["ground floor", "first floor", "attic"]),
        act: Act {
            tool: "air_room",
            about: "Runs the ventilation of a room.",
            ask: "Please run the ventilation of {name} for {n} hours, at {choice} speed.",
            cue: "run the ventilation",
            amount: Amount { field: "run_time", said: "hours", taken: "seconds", ratio: 3600, most: 4 },
            choice: ("speed", &["slow", "medium", "boost"]),
        },
        house: [
            ("night guard phone", "0341 5550 26"),
            ("alarm code", "6190"),
            ("box office hours", "16:00 to 21:30"),
        ],
        handbook: [
            ("fog machines", "The smoke detectors go back on after {} minutes."),
            ("lending chairs", "Up to {} chairs can be borrowed without a form."),
            ("sound limits", "After ten in the evening the limit is {} decibels."),
            ("the goods lift", "The goods lift carries {} kilograms."),
            ("guest passes", "A guest pass is valid for {} days."),
        ],
        procedure: (
            "opening the hall",
            [
                "unlock the fire doors",
                "switch on the desk lights",
                "test the microphones",
                "lower the screen",
                "open the coat racks",
                "start the queue display",
            ],
        ),
        rules: [
            "Levels are percent, from 0 to 100.",
            "Do not switch anything off while an event is running.",
            "Tell people which room you mean if there is any doubt.",
        ],
        remarks: [
            "Dimmer hums a little.",
            "New carpet since summer.",
            "Key hangs at the porter's desk.",
            "Window handle is loose.",
        ],
    },
];
