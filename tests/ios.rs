//! Reading an XCUITest hierarchy.
//!
//! The screens in `tests/fixtures/ios/` were read off an iPhone 16 Simulator
//! (iOS 18.6, Xcode 27.3): a small SwiftUI sign-in app, Settings and the home
//! screen. The short hierarchies written out here pin shapes those do not hold.

use jev_pilot::act::{Catalog, Operation};
use jev_pilot::platform::Ios;

const SCREEN: &str = r#"
<XCUIElementTypeApplication type="XCUIElementTypeApplication" name="Settings"
    enabled="true" visible="true" x="0" y="0" width="390" height="844">
  <XCUIElementTypeCell type="XCUIElementTypeCell" enabled="true" visible="true"
      x="0" y="100" width="390" height="44">
    <XCUIElementTypeStaticText type="XCUIElementTypeStaticText" label="Wi-Fi"
        enabled="true" visible="true" x="16" y="110" width="100" height="20"/>
    <XCUIElementTypeStaticText type="XCUIElementTypeStaticText" label="Not Connected"
        enabled="true" visible="true" x="200" y="110" width="150" height="20"/>
  </XCUIElementTypeCell>
  <XCUIElementTypeButton type="XCUIElementTypeButton" label="Done"
      enabled="true" visible="true" x="300" y="20" width="60" height="30"/>
  <XCUIElementTypeButton type="XCUIElementTypeButton" label="Hidden"
      enabled="true" visible="false" x="0" y="0" width="10" height="10"/>
  <XCUIElementTypeButton type="XCUIElementTypeButton" label="Greyed"
      enabled="false" visible="true" x="0" y="0" width="10" height="10"/>
</XCUIElementTypeApplication>
"#;

/// A cell carries its title and subtitle as child text, the same shape Android
/// uses, so the row keeps its own label rather than the leaves being listed.
///
/// This is the custom-cell and SwiftUI `List` shape, where each `Text` becomes
/// its own accessibility element under the row.
#[test]
fn a_cell_takes_the_label_of_the_text_it_contains() {
    let snapshot = Ios.parse_hierarchy(SCREEN).expect("fixture parses");

    let (_, cell) = snapshot
        .refs()
        .find(|(_, element)| &*element.label == "Wi-Fi")
        .expect("the Wi-Fi row is present");

    assert_eq!(cell.detail.as_deref(), Some("Not Connected"));
    assert_eq!(cell.bounds.center().y, 122);
}

/// Offscreen and disabled elements are in the hierarchy but cannot be acted on.
/// Offering them would be offering a choice that is certain to fail.
#[test]
fn invisible_and_disabled_elements_are_not_offered() {
    let snapshot = Ios.parse_hierarchy(SCREEN).expect("fixture parses");

    let labels: Vec<&str> = snapshot
        .refs()
        .map(|(_, element)| &*element.label)
        .collect();

    assert!(labels.contains(&"Done"));
    assert!(!labels.contains(&"Hidden"), "got {labels:?}");
    assert!(!labels.contains(&"Greyed"), "got {labels:?}");
}

/// iOS has no system Back, so a catalog built for it must not offer one.
#[test]
fn an_ios_catalog_offers_no_system_back() {
    let snapshot = Ios.parse_hierarchy(SCREEN).expect("fixture parses");
    let catalog = Catalog::for_screen(&snapshot, &Ios);

    assert!(!catalog.operations().contains(&Operation::Back));
    assert!(catalog.operations().contains(&Operation::Home));
    assert!(catalog.operations().contains(&Operation::Peek));
}

/// A default system cell style merges its title and subtitle into the cell's
/// own label, leaving no accessible text children to absorb. The row still has
/// to be described, so the cell's own label is used directly.
#[test]
fn a_cell_that_already_merged_its_text_keeps_that_label() {
    const MERGED: &str = r#"
    <XCUIElementTypeApplication type="XCUIElementTypeApplication" enabled="true" visible="true"
        x="0" y="0" width="390" height="844">
      <XCUIElementTypeCell type="XCUIElementTypeCell" label="Bluetooth, On"
          enabled="true" visible="true" x="0" y="200" width="390" height="44"/>
    </XCUIElementTypeApplication>
    "#;

    let snapshot = Ios.parse_hierarchy(MERGED).expect("fixture parses");
    let (_, cell) = snapshot.refs().next().expect("the row is present");

    assert_eq!(&*cell.label, "Bluetooth, On");
    assert_eq!(cell.detail, None);
}

/// Static text is a label, not a target: a `UILabel` is not user-interactive by
/// default. Offering one as a tap would be offering a choice that does nothing.
#[test]
fn bare_static_text_is_not_offered_as_an_action() {
    const HEADING: &str = r#"
    <XCUIElementTypeApplication type="XCUIElementTypeApplication" enabled="true" visible="true"
        x="0" y="0" width="390" height="844">
      <XCUIElementTypeStaticText type="XCUIElementTypeStaticText" label="Settings"
          enabled="true" visible="true" x="16" y="60" width="200" height="34"/>
      <XCUIElementTypeButton type="XCUIElementTypeButton" label="Edit"
          enabled="true" visible="true" x="300" y="60" width="60" height="34"/>
    </XCUIElementTypeApplication>
    "#;

    let snapshot = Ios.parse_hierarchy(HEADING).expect("fixture parses");
    let labels: Vec<&str> = snapshot.refs().map(|(_, e)| &*e.label).collect();

    assert_eq!(labels, vec!["Edit"], "static text must not be a target");
}

/// A secure text field is marked protected, so what the run types into it is
/// never repeated in its account of the step.
#[test]
fn a_secure_text_field_is_protected() {
    let xml = r#"
<XCUIElementTypeApplication type="XCUIElementTypeApplication" name="Login"
    enabled="true" visible="true" x="0" y="0" width="390" height="844">
  <XCUIElementTypeTextField type="XCUIElementTypeTextField" label="Email"
      enabled="true" visible="true" x="0" y="100" width="390" height="44"/>
  <XCUIElementTypeSecureTextField type="XCUIElementTypeSecureTextField" label="Password"
      enabled="true" visible="true" x="0" y="200" width="390" height="44"/>
</XCUIElementTypeApplication>
"#;
    let snapshot = Ios.parse_hierarchy(xml).expect("parses");

    let protected: Vec<(String, bool)> = snapshot
        .refs()
        .map(|(handle, element)| {
            (
                element.label.to_string(),
                snapshot.is_protected(handle).expect("fresh"),
            )
        })
        .collect();
    assert_eq!(
        protected,
        [("Email".to_owned(), false), ("Password".to_owned(), true)]
    );
}

/// A screen read off a Simulator.
fn read(name: &str) -> jev_pilot::snapshot::Snapshot {
    let path = format!("tests/fixtures/ios/{name}.xml");
    let raw = std::fs::read_to_string(&path).expect("the fixture is there");
    Ios.parse_hierarchy(&raw).expect("it parses")
}

/// Every row as a run would read it.
fn rows(screen: &jev_pilot::snapshot::Snapshot) -> Vec<String> {
    screen
        .refs()
        .map(|(_, element)| element.describe())
        .collect()
}

/// An empty field has no label and no value, only a placeholder, and it is
/// exactly the row a form needs acted on. It was dropped for having nothing
/// to say, so a sign-in page offered nothing to sign in with.
#[test]
fn empty_fields_are_named_by_their_placeholders() {
    let screen = read("sign-in");

    assert_eq!(
        rows(&screen),
        ["Email — empty", "Password — empty", "Remember me — off"]
    );
    let marks: Vec<(bool, bool)> = screen
        .refs()
        .map(|(row, element)| (element.editable, screen.is_protected(row).expect("fresh")))
        .collect();
    assert_eq!(marks, [(true, false), (true, true), (false, false)]);
}

/// What a screen says, what it refuses, and whose it is travel with it.
#[test]
fn a_screen_says_its_headings_and_its_disabled_controls() {
    let screen = read("sign-in");

    assert_eq!(screen.notices().collect::<Vec<_>>(), ["Sign in to Demo"]);
    assert_eq!(screen.unavailable().collect::<Vec<_>>(), ["Sign in"]);
    assert_eq!(screen.app(), Some("dev.jevpilot.signin"));
    assert!(!screen.keyboard_open());
}

/// A field that holds something keeps its name, and the keyboard is the
/// rendering of a field rather than a row for every letter of the alphabet.
#[test]
fn a_filled_form_keeps_its_names_and_leaves_out_the_keyboard() {
    let screen = read("sign-in-filled");

    assert_eq!(
        rows(&screen),
        [
            "Email — ana@example.com",
            "Password — ••••••••••",
            "Remember me — off",
            "Sign in"
        ]
    );
    assert!(screen.keyboard_open());
}

/// SwiftUI draws a toggle as a switch holding the real one, and a tap in the
/// middle of the outer one lands on its words and does nothing.
#[test]
fn a_toggle_is_tapped_on_its_switch() {
    let screen = read("sign-in");
    let (toggle, _) = screen.refs().nth(2).expect("the toggle");

    let at = screen.tap_point(toggle).expect("it can be reached");

    assert!((328..=379).contains(&at.x), "{at:?}");
}

/// iOS does not mark a one-time-code field, so it is told by its name, as it
/// is on Android, and a secret can be typed into it.
#[test]
fn a_one_time_code_field_takes_a_secret() {
    let screen = read("one-time-code");

    assert_eq!(rows(&screen), ["6-digit code — empty", "Verify"]);
    let (field, _) = screen.refs().next().expect("the field");
    assert!(screen.is_protected(field).expect("fresh"));
}

/// Nor is the code itself repeated once it is in.
#[test]
fn a_code_already_typed_is_not_repeated() {
    let raw = std::fs::read_to_string("tests/fixtures/ios/one-time-code.xml")
        .expect("the fixture is there")
        .replace(
            "placeholderValue=\"6-digit code\"",
            "placeholderValue=\"6-digit code\" value=\"482913\"",
        );
    let screen = Ios.parse_hierarchy(&raw).expect("it parses");

    assert_eq!(rows(&screen), ["6-digit code — filled in", "Verify"]);
}

/// Apps space a code out as it is typed, and some name the box only for their
/// own tests.
#[test]
fn a_code_is_known_spaced_out_or_by_its_identifier_alone() {
    for field in [
        r#"placeholderValue="6-digit code" value="482 913""#,
        r#"placeholderValue="Security code" value="482-913""#,
        r#"identifier="otp_code" value="482913""#,
        r#"label="Verification code" identifier="field_0" value="482913""#,
    ] {
        let screen = Ios
            .parse_hierarchy(&format!(
                r#"<XCUIElementTypeApplication x="0" y="0" width="393" height="852">
                     <XCUIElementTypeTextField {field} x="0" y="100" width="393" height="40"/>
                     <XCUIElementTypeTextField x="0" y="200" width="393" height="40"/>
                   </XCUIElementTypeApplication>"#
            ))
            .expect("it parses");

        let (row, element) = screen.refs().next().expect("the field");
        assert_eq!(element.detail.as_deref(), Some("filled in"), "{field}");
        assert!(screen.is_protected(row).expect("fresh"), "{field}");
    }
}

/// A Settings row is a cell holding a button holding the words and two
/// pictures. It is one row, said once, and what lies past the bottom of the
/// screen or behind a bar is not offered.
#[test]
fn settings_rows_are_said_once_and_only_where_they_can_be_tapped() {
    let screen = read("settings");
    let rows = rows(&screen);

    assert_eq!(rows[0], "Search — empty");
    assert!(rows.contains(&"General".to_owned()), "{rows:?}");
    let mut once = rows.clone();
    once.sort();
    once.dedup();
    assert_eq!(once.len(), rows.len(), "{rows:?}");
    assert!(
        !rows
            .iter()
            .any(|row| row.contains("chevron") || row.contains("apple.id")),
        "{rows:?}"
    );
    for (row, element) in screen.refs() {
        let at = screen.tap_point(row).expect("in reach");
        assert!((0..852).contains(&at.y), "{element:?}");
    }
    assert_eq!(screen.app(), Some("com.apple.Preferences"));
}

/// The home screen's rows are its icons, on the page now showing.
#[test]
fn the_home_screen_offers_its_icons() {
    let rows = rows(&read("home-screen"));

    assert!(rows.contains(&"Safari".to_owned()), "{rows:?}");
    assert!(
        !rows.iter().any(|row| row.contains("App Library")),
        "{rows:?}"
    );
}

/// The switcher's cards have no type of their own, only an identifier.
#[test]
fn the_app_switcher_offers_each_app() {
    let rows = rows(&read("app-switcher"));

    assert!(rows.iter().any(|row| row.starts_with("SignIn")), "{rows:?}");
    assert!(!rows.iter().any(|row| row.contains("sceneID")), "{rows:?}");
}

/// Each card lies partly under the next, and is tapped on what shows of it.
#[test]
fn a_card_under_another_is_tapped_where_it_shows() {
    let screen = read("app-switcher");
    let (maps, _) = screen
        .refs()
        .find(|(_, row)| &*row.label == "Maps")
        .expect("the card");

    let at = screen.tap_point(maps).expect("it can be reached");

    assert!((18..86).contains(&at.x), "{at:?}");
}

#[test]
fn how_long_the_screen_has_been_still_is_read() {
    let still = |root: &str| {
        Ios.parse_hierarchy(&format!("<XCUIElementTypeApplication {root}/>"))
            .expect("it parses")
            .quiet_for_ms()
    };

    assert_eq!(still(r#"quiet-ms="340""#), Some(340));
    assert_eq!(still(""), None);
}

/// An alert takes every touch, so what is behind it is neither offered nor
/// said.
#[test]
fn only_an_alerts_own_rows_are_offered_under_it() {
    let screen = Ios
        .parse_hierarchy(
            r#"
<XCUIElementTypeApplication label="Bank" x="0" y="0" width="393" height="852">
  <XCUIElementTypeButton label="Pay" x="0" y="700" width="393" height="44"/>
  <XCUIElementTypeStaticText label="Balance" x="0" y="100" width="393" height="20"/>
  <XCUIElementTypeAlert label="Log out?" x="60" y="350" width="270" height="140">
    <XCUIElementTypeStaticText label="Log out?" x="80" y="360" width="230" height="20"/>
    <XCUIElementTypeButton label="Cancel" x="60" y="446" width="135" height="44"/>
    <XCUIElementTypeButton label="Log out" x="195" y="446" width="135" height="44"/>
  </XCUIElementTypeAlert>
</XCUIElementTypeApplication>"#,
        )
        .expect("it parses");

    assert_eq!(rows(&screen), ["Cancel", "Log out"]);
    assert_eq!(screen.notices().collect::<Vec<_>>(), ["Log out?"]);
}

/// A list scrolls under the bars, and a tap there lands on the bar.
#[test]
fn a_row_scrolled_behind_a_bar_is_not_offered() {
    let screen = Ios
        .parse_hierarchy(
            r#"
<XCUIElementTypeApplication label="Bank" x="0" y="0" width="393" height="852">
  <XCUIElementTypeTable x="0" y="0" width="393" height="852">
    <XCUIElementTypeCell label="Behind the top" x="0" y="50" width="393" height="44"/>
    <XCUIElementTypeCell label="Half behind" x="0" y="80" width="393" height="44"/>
    <XCUIElementTypeCell label="Behind the tabs" x="0" y="790" width="393" height="44"/>
  </XCUIElementTypeTable>
  <XCUIElementTypeNavigationBar identifier="Accounts" x="0" y="50" width="393" height="54">
    <XCUIElementTypeButton label="Back" x="8" y="56" width="70" height="44"/>
  </XCUIElementTypeNavigationBar>
  <XCUIElementTypeTabBar x="0" y="769" width="393" height="83">
    <XCUIElementTypeButton label="Home" selected="true" x="0" y="769" width="196" height="49"/>
  </XCUIElementTypeTabBar>
</XCUIElementTypeApplication>"#,
        )
        .expect("it parses");

    assert_eq!(rows(&screen), ["Half behind", "Back", "Home — selected"]);
    let (half, _) = screen.refs().next().expect("the row");
    let at = screen.tap_point(half).expect("in reach");
    assert!(at.y >= 104, "below the bar: {at:?}");
}

/// The bars of the screen behind a sheet are behind it too.
#[test]
fn a_sheet_over_a_tab_bar_keeps_its_buttons() {
    let screen = Ios
        .parse_hierarchy(
            r#"
<XCUIElementTypeApplication label="Bank" x="0" y="0" width="393" height="852">
  <XCUIElementTypeTabBar x="0" y="769" width="393" height="83"/>
  <XCUIElementTypeSheet x="0" y="600" width="393" height="252">
    <XCUIElementTypeButton label="Cancel" x="8" y="778" width="377" height="56"/>
  </XCUIElementTypeSheet>
</XCUIElementTypeApplication>"#,
        )
        .expect("it parses");

    assert_eq!(rows(&screen), ["Cancel"]);
}

/// The only box on a screen that asks for a code is the code's, whatever the
/// app calls it for its own tests, unless that says it is another kind.
#[test]
fn the_only_box_on_a_code_screen_is_the_codes() {
    let protected = |identifier: &str| {
        let screen = Ios
            .parse_hierarchy(&format!(
                r#"<XCUIElementTypeApplication x="0" y="0" width="393" height="852">
                     <XCUIElementTypeStaticText label="Enter the code we sent you"
                         x="0" y="50" width="393" height="20"/>
                     <XCUIElementTypeTextField {identifier} value="482913"
                         x="0" y="100" width="393" height="40"/>
                   </XCUIElementTypeApplication>"#
            ))
            .expect("it parses");
        let (row, _) = screen.refs().next().expect("the field");
        screen.is_protected(row).expect("fresh")
    };

    assert!(protected(""));
    assert!(protected(r#"identifier="field_0""#));
    assert!(!protected(r#"identifier="promo_input""#));
}

/// SwiftUI disables the button and not the cell around it.
#[test]
fn a_cell_around_a_disabled_button_is_not_offered() {
    let screen = Ios
        .parse_hierarchy(
            r#"
<XCUIElementTypeApplication x="0" y="0" width="393" height="852">
  <XCUIElementTypeCell x="0" y="100" width="393" height="44">
    <XCUIElementTypeButton label="Submit" enabled="false" x="16" y="104" width="361" height="36">
      <XCUIElementTypeStaticText label="Submit" x="16" y="110" width="60" height="20"/>
    </XCUIElementTypeButton>
  </XCUIElementTypeCell>
</XCUIElementTypeApplication>"#,
        )
        .expect("it parses");

    assert_eq!(rows(&screen), Vec::<String>::new());
    assert_eq!(screen.unavailable().collect::<Vec<_>>(), ["Submit"]);
}
