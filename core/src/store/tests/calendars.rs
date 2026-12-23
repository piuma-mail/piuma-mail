//! Connected calendars, and what travels in the sync space.

use rusqlite::params;

use super::{carry, imap_account, space_rows_of};
use crate::groups::{AddressGroup, GroupAddress};
use crate::store::Store;

#[test]
fn the_space_tables_go_from_one_store_to_another() {
    let mut mac = Store::open_in_memory().unwrap();
    let w = mac
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    mac.add_alias(w, "fatture@studio.it").unwrap();
    mac.set_setting("appearance.theme", "dark").unwrap();
    mac.set_setting("hint.swipe_played", "1").unwrap();
    mac.save_address_group(&AddressGroup {
        name: "Work".into(),
        color: "#2F8F83".into(),
        notify: true,
        addresses: vec![GroupAddress {
            account: w,
            email: "fatture@studio.it".into(),
        }],
        ..Default::default()
    })
    .unwrap();
    let json = format!("{:?}", serde_json::to_string(&space_rows_of(&mac)));
    assert!(!json.contains("swipe_played"));

    // The phone already has another account, so ids differ.
    let mut phone = Store::open_in_memory().unwrap();
    let p = phone
        .add_account(&imap_account("Home", "teo@posta.it", "#E0782F"))
        .unwrap();
    carry(&mut mac, &mut phone);
    let here = phone
        .accounts()
        .unwrap()
        .into_iter()
        .find(|a| a.email == "matteo@studio.it")
        .unwrap()
        .id;
    assert_ne!(here, w);
    assert_eq!(phone.accounts().unwrap().len(), 2);
    assert_eq!(phone.account(p).unwrap().unwrap().email, "teo@posta.it");
    assert_eq!(phone.aliases(here).unwrap(), ["fatture@studio.it"]);
    let groups = phone.address_groups().unwrap();
    assert_eq!(groups[0].addresses[0].account, here);
    assert_eq!(
        phone.setting("appearance.theme").unwrap().as_deref(),
        Some("dark")
    );
    // Taken in twice, nothing doubles.
    carry(&mut mac, &mut phone);
    assert_eq!(phone.accounts().unwrap().len(), 2);
    assert_eq!(phone.address_groups().unwrap().len(), 1);
    // The phone's own account stays: absence removes nothing.
    assert!(phone.account(p).unwrap().is_some());
}

#[test]
fn calendars_keep_their_switches_and_only_busy_events() {
    use crate::calendar::RemoteCalendar;
    let mut store = Store::open_in_memory().unwrap();
    let source = store
        .add_calendar_source(
            "caldav",
            "iCloud",
            "https://cal/home/",
            "teo@icloud.com",
            None,
        )
        .unwrap();
    let cal = |url: &str, name: &str| RemoteCalendar {
        url: url.into(),
        name: name.into(),
        color: Some("#E0782F".into()),
        read_only: false,
    };
    store
        .set_calendars(
            source,
            &[
                cal("https://cal/p/", "Personal"),
                cal("https://cal/f/", "Family"),
            ],
        )
        .unwrap();
    let first = store.calendars().unwrap();
    assert_eq!(first.len(), 2);
    store.set_calendar_availability(first[1].id, false).unwrap();
    store
        .set_calendars(
            source,
            &[
                cal("https://cal/p/", "Personal"),
                cal("https://cal/f/", "Family 2"),
            ],
        )
        .unwrap();
    let again = store.calendars().unwrap();
    assert_eq!(again[1].name, "Family 2");
    assert!(!again[1].availability);

    let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nDTSTART:20261023T133000Z\r\n\
        DTEND:20261023T143000Z\r\nSUMMARY:Dentist\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:2\r\n\
        DTSTART:20261023T100000Z\r\nDTEND:20261023T110000Z\r\nSUMMARY:Free\r\nTRANSP:TRANSPARENT\r\n\
        END:VEVENT\r\nEND:VCALENDAR\r\n";
    let events = crate::invite::events(ics);
    store.set_calendar_events(again[0].id, &events).unwrap();
    store.set_calendar_events(again[1].id, &events).unwrap();
    let busy = store.busy(1_792_750_000, 1_792_770_000).unwrap();
    assert_eq!(busy.len(), 1);
    assert_eq!(
        (busy[0].summary.as_str(), busy[0].calendar.as_str()),
        ("Dentist", "Personal")
    );

    store.delete_calendar_source(source).unwrap();
    assert!(store.calendars().unwrap().is_empty());
    assert!(store.busy(0, i64::MAX / 2).unwrap().is_empty());
}

#[test]
fn a_calendar_source_keeps_why_it_could_not_be_read() {
    let mut store = Store::open_in_memory().unwrap();
    let id = store
        .add_calendar_source("caldav", "Work", "https://dav.example.com/", "a", None)
        .unwrap();
    store
        .set_calendars(
            id,
            &[crate::calendar::RemoteCalendar {
                url: "https://dav.example.com/cal/".into(),
                name: "Cal".into(),
                color: None,
                read_only: false,
            }],
        )
        .unwrap();
    let error = |s: &Store| {
        let source = &s.calendar_sources().unwrap()[0];
        (source.error.clone(), source.error_at)
    };
    assert_eq!(error(&store), (None, None));
    store
        .set_calendar_error(id, Some("not trusted"), 1000)
        .unwrap();
    assert_eq!(error(&store), (Some("not trusted".into()), Some(1000)));
    // Saying so never forgets what was read.
    assert_eq!(store.calendars().unwrap().len(), 1);
    store.set_calendar_error(id, None, 2000).unwrap();
    assert_eq!(error(&store), (None, None));
    store.set_calendar_error(id, Some("x"), 3000).unwrap();
    store.delete_calendar_source(id).unwrap();
    assert!(store.calendar_sources().unwrap().is_empty());
}

#[test]
fn a_feed_keeps_how_often_it_asks_to_be_read() {
    let store = Store::open_in_memory().unwrap();
    let id = store
        .add_calendar_source("ics", "Holidays", "https://h/", "", None)
        .unwrap();
    let every = |s: &Store| s.calendar_sources().unwrap()[0].refresh;
    assert_eq!(every(&store), None);
    store.set_calendar_refresh(id, Some(3600)).unwrap();
    assert_eq!(every(&store), Some(3600));
    store.set_calendar_refresh(id, None).unwrap();
    assert_eq!(every(&store), None);
}

#[test]
fn connected_calendars_travel_and_keep_what_was_read_here() {
    use crate::calendar::RemoteCalendar;
    let cal = |url: &str, name: &str| RemoteCalendar {
        url: url.into(),
        name: name.into(),
        color: None,
        read_only: false,
    };
    let mut mac = Store::open_in_memory().unwrap();
    let w = mac
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    let icloud = mac
        .add_calendar_source(
            "caldav",
            "iCloud",
            "https://caldav.icloud.com/1/",
            "teo",
            None,
        )
        .unwrap();
    mac.set_calendars(icloud, &[cal("/home/", "Home"), cal("/work/", "Work")])
        .unwrap();
    let fm = mac
        .add_calendar_source("caldav", "Fastmail", "https://fm/", "", Some(w))
        .unwrap();
    mac.set_calendars(fm, &[cal("/fm/", "Personal")]).unwrap();
    mac.set_calendar_synced(icloud, 500).unwrap();
    let before = format!("{:?}", space_rows_of(&mac));
    // Reading a source again isn't a change to sync.
    mac.set_calendar_synced(icloud, 900).unwrap();
    assert_eq!(format!("{:?}", space_rows_of(&mac)), before);

    let mut phone = Store::open_in_memory().unwrap();
    phone
        .add_account(&imap_account("Home", "teo@posta.it", "#E0782F"))
        .unwrap();
    carry(&mut mac, &mut phone);
    let work = phone
        .accounts()
        .unwrap()
        .into_iter()
        .find(|a| a.email == "matteo@studio.it")
        .unwrap()
        .id;
    let sources = phone.calendar_sources().unwrap();
    assert_eq!(sources.len(), 2);
    let by_name = |n: &str| sources.iter().find(|s| s.name == n).unwrap();
    assert_eq!(by_name("iCloud").synced, None);
    assert_eq!(by_name("Fastmail").account, Some(work));
    let icloud_here = by_name("iCloud").id;
    assert_eq!(phone.calendars().unwrap().len(), 3);
    // What the phone read stays across the next round.
    let home = phone
        .calendars()
        .unwrap()
        .into_iter()
        .find(|c| c.url == "/home/")
        .unwrap()
        .id;
    phone
        .conn
        .execute(
            "INSERT INTO calendar_event (calendar, uid, start, end, all_day, floating, summary)
                 VALUES (?1, 'yoga', 10, 20, 0, 0, 'Yoga')",
            params![home],
        )
        .unwrap();
    phone.set_calendar_synced(icloud_here, 700).unwrap();
    // Meanwhile the Mac renamed one calendar and dropped Fastmail.
    mac.set_calendars(icloud, &[cal("/home/", "Casa"), cal("/work/", "Work")])
        .unwrap();
    mac.delete_calendar_source(fm).unwrap();
    carry(&mut mac, &mut phone);
    let sources = phone.calendar_sources().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].synced, Some(700));
    let mut names: Vec<String> = phone
        .calendars()
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    names.sort();
    assert_eq!(names, ["Casa", "Work"]);
    let events: i64 = phone
        .conn
        .query_row("SELECT COUNT(*) FROM calendar_event", [], |r| r.get(0))
        .unwrap();
    assert_eq!(events, 1);
}

#[test]
fn a_calendar_source_removed_elsewhere_goes_with_its_cached_events() {
    let mut mac = Store::open_in_memory().unwrap();
    let mut store = Store::open_in_memory().unwrap();
    let source = mac
        .add_calendar_source("ics", "Holidays", "https://h/", "", None)
        .unwrap();
    mac.set_calendars(
        source,
        &[crate::calendar::RemoteCalendar {
            url: "https://h/calendar".into(),
            name: "Holidays".into(),
            color: None,
            read_only: true,
        }],
    )
    .unwrap();
    carry(&mut mac, &mut store);
    let here = store.calendar_sources().unwrap()[0].id;
    let calendar = store.calendars().unwrap()[0].id;
    store
        .conn
        .execute(
            "INSERT INTO calendar_event (calendar, uid, start, end, all_day, floating, summary)
             VALUES (?1, 'holiday', 10, 20, 0, 0, 'Holiday')",
            params![calendar],
        )
        .unwrap();
    store.set_calendar_refresh(here, Some(3600)).unwrap();
    // A round that changes nothing leaves the local data alone.
    carry(&mut mac, &mut store);
    assert_eq!(store.calendar_sources().unwrap().len(), 1);
    mac.delete_calendar_source(source).unwrap();
    carry(&mut mac, &mut store);
    assert!(store.calendar_sources().unwrap().is_empty());
    assert!(store.calendars().unwrap().is_empty());
    for table in ["calendar_event", "calendar_refresh"] {
        let count: i64 = store
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    // Repeating it remains safe.
    carry(&mut mac, &mut store);
}
