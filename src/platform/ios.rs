//! iOS, read through an XCUITest element hierarchy.
//!
//! Corrected against screens read off an iPhone 16 Simulator, kept in
//! `tests/fixtures/ios/`. The reader written before them, from the documented
//! attributes alone, dropped every empty field, offered each letter of the
//! keyboard as a row, and said nothing of what the screen says or refuses.
//! A physical iPhone has not been read yet.

use super::code::{asks_for_a_code, names_a_code, names_another_code};
use super::{HierarchyError, Platform};
use crate::act::Operation;
use crate::snapshot::{Bounds, Element, Snapshot};

/// iOS, driven through XCUITest and a WebDriverAgent-style session.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ios;

/// iOS has no system Back: returning is a per-screen affordance, either a
/// navigation-bar button (an ordinary element) or an edge swipe. Offering a
/// system Back here would invite a choice the device cannot carry out.
const OPERATIONS: &[Operation] = &[
    Operation::Tap,
    Operation::DoubleTap,
    Operation::LongPress,
    Operation::SwipeLeft,
    Operation::SwipeRight,
    Operation::Peek,
    Operation::ScrollUp,
    Operation::ScrollDown,
    Operation::Home,
    Operation::AppSwitcher,
    Operation::Submit,
    // Going back into the app a goal is about is offered by the catalog
    // only on a screen that belongs to some other app; listing it here says
    // this platform has such a thing as another app.
    Operation::Return,
    Operation::Wait,
    Operation::Done,
    Operation::Blocked,
];

/// Element types a person can act on directly.
///
/// Mirrors the interactive half of `XCUIElementType`. Notably absent:
/// `StaticText`, which is what a `UILabel` becomes. It carries
/// `isUserInteractionEnabled = false` by default and no trait implying
/// interactivity, so it is a text node rather than a target — and treating it
/// as one stops a cell from absorbing the title and subtitle it contains.
/// Container types (`Other`, `Group`, `Table`, `ScrollView`, `TabBar`,
/// `NavigationBar`, `Image`) are absent for the same reason: their children are
/// the targets, not them.
const HITTABLE: &[&str] = &[
    "Button",
    "Cell",
    "CheckBox",
    "ColorWell",
    "ComboBox",
    "DatePicker",
    "DecrementArrow",
    "DisclosureTriangle",
    "Icon",
    "IncrementArrow",
    "Key",
    "Link",
    "MenuBarItem",
    "MenuButton",
    "MenuItem",
    "PageIndicator",
    "Picker",
    "PickerWheel",
    "PopUpButton",
    "RadioButton",
    "SearchField",
    "SecureTextField",
    "SegmentedControl",
    "Slider",
    "Stepper",
    "Switch",
    "Tab",
    "TextField",
    "TextView",
    "Toggle",
    "ToolbarButton",
];

/// Element types that accept typed text.
const EDITABLE: &[&str] = &["SearchField", "SecureTextField", "TextField", "TextView"];

impl Platform for Ios {
    fn name(&self) -> &'static str {
        "iOS"
    }

    fn operations(&self) -> &'static [Operation] {
        OPERATIONS
    }
}

impl Ios {
    /// Read a XCUITest hierarchy into an observation.
    ///
    /// The attributes are XCUITest's own (`label`, `value`, `identifier`,
    /// `placeholderValue`, `enabled`, `selected` and the frame), on a tag named
    /// for the element's type. `bundle-id` on the root says whose screen it is, and
    /// `quiet-ms` how long it has been still.
    ///
    /// The reading is this platform's own rather than part of [`Platform`]:
    /// nothing reads a hierarchy without knowing which platform spelled it,
    /// and a browser has no hierarchy at all.
    ///
    /// # Errors
    /// Returns [`HierarchyError`] when the hierarchy is unreadable, or holds
    /// more actionable elements than a single judgment can address.
    pub fn parse_hierarchy(&self, raw: &str) -> Result<Snapshot, HierarchyError> {
        let document =
            roxmltree::Document::parse(raw).map_err(|error| HierarchyError::Malformed {
                detail: error.to_string().into_boxed_str(),
            })?;

        let screen = Screen::of(&document);
        let nodes: Vec<roxmltree::Node> = screen.nodes().collect();
        let actionable: Vec<roxmltree::Node> = nodes
            .iter()
            .copied()
            .filter(|node| is_actionable(node) && !says_what_it_holds(node))
            .collect();
        // A code box that names nothing is recognised by the screen it is on,
        // and only when it is the one box there that names nothing.
        let lone_code_box = actionable
            .iter()
            .filter(|node| is_editable(node) && field_name(node).is_none())
            .count()
            == 1
            && nodes
                .iter()
                .filter_map(|node| attribute(node, "label"))
                .any(asks_for_a_code);

        let mut protected = Vec::new();
        let mut elements: Vec<Element> = Vec::new();
        for node in &actionable {
            let Some(mut bounds) = screen.within_reach(&touched(node)) else {
                continue;
            };
            if is_card(node)
                && let Some(next) = next_card(node)
            {
                bounds.right = bounds.right.min(next.left.max(bounds.left + 1));
            }
            let Some((label, detail, secret)) = described(node, lone_code_box) else {
                continue;
            };
            let element = Element {
                label,
                detail,
                editable: is_editable(node),
                bounds,
            };
            // The same control is sometimes in the tree twice, frame and all.
            if elements.contains(&element) {
                continue;
            }
            protected.push(secret);
            elements.push(element);
        }

        Snapshot::new(elements)
            .map(|snapshot| {
                snapshot
                    .with_protected(protected)
                    .with_keyboard_open(screen.keyboard_top.is_some())
                    .in_app(attribute(&document.root_element(), "bundle-id").map(Box::from))
                    .saying(screen.notices())
                    .offering_but_refusing(screen.refused())
                    .quiet_for(
                        attribute(&document.root_element(), "quiet-ms")
                            .and_then(|ms| ms.parse().ok()),
                    )
            })
            .map_err(HierarchyError::from)
    }
}

/// How many notices travel with a screen: a bound, as it is on Android, so
/// that a dense screen does not crowd out the rows.
const MAX_NOTICES: usize = 24;

/// The part of a hierarchy a person could see and touch.
struct Screen<'a, 'input> {
    /// What takes the touches: the application, or the alert over it.
    root: roxmltree::Node<'a, 'input>,
    /// The application's frame.
    frame: Option<Bounds>,
    /// Where the soft keyboard begins, when one is up. Its own window also
    /// holds the bar of suggestions above the keys.
    keyboard_top: Option<i32>,
    /// The windows that are the keyboard's.
    keyboards: Vec<roxmltree::NodeId>,
    /// The bars drawn over whatever scrolls beneath them.
    bars: Vec<(roxmltree::NodeId, Bounds)>,
}

impl<'a, 'input> Screen<'a, 'input> {
    fn of(document: &'a roxmltree::Document<'input>) -> Self {
        let application = document.root_element();
        let frame = parse_bounds(&application).filter(|frame| !is_flat(*frame));
        let on_screen = |node: &roxmltree::Node| {
            parse_bounds(node).filter(|bounds| {
                !is_flat(*bounds) && frame.is_none_or(|frame| overlaps(*bounds, frame))
            })
        };
        let of_kind = |kinds: &'static [&'static str]| {
            application
                .descendants()
                .filter(move |node| kind_of(node).is_some_and(|kind| kinds.contains(&kind)))
                .filter_map(move |node| on_screen(&node).map(|bounds| (node, bounds)))
        };

        let mut keyboard_top: Option<i32> = None;
        let mut keyboards = Vec::new();
        for (keyboard, bounds) in of_kind(&["Keyboard"]) {
            // The whole window is the keyboard's, unless it is the app's own.
            let window = keyboard
                .ancestors()
                .find(|node| kind_of(node) == Some("Window"))
                .filter(|window| {
                    window
                        .prev_siblings()
                        .skip(1)
                        .any(|before| before.is_element())
                });
            let top = window
                .into_iter()
                .flat_map(|window| window.descendants())
                .filter(|node| attribute(node, "identifier") == Some("SystemInputAssistantView"))
                .filter_map(|node| on_screen(&node))
                .map(|bar| bar.top)
                .fold(bounds.top, i32::min);
            keyboard_top = Some(keyboard_top.map_or(top, |known| known.min(top)));
            keyboards.push(window.unwrap_or(keyboard).id());
        }
        // The last one drawn is the one on top. It takes every touch, so the
        // rest of the screen is neither offered nor said.
        let root = of_kind(&["Alert", "Sheet"])
            .next_back()
            .map_or(application, |(modal, _)| modal);
        let bars = of_kind(&["NavigationBar", "TabBar", "Toolbar"])
            // Those behind an alert or a sheet are behind its buttons too.
            .filter(|(node, _)| node.ancestors().any(|above| above == root))
            .filter(|(_, bar)| {
                frame.is_some_and(|frame| (bar.right - bar.left) * 2 > frame.right - frame.left)
            })
            .map(|(node, bar)| (node.id(), bar))
            .collect();
        Self {
            root,
            frame,
            keyboard_top,
            keyboards,
            bars,
        }
    }

    /// Every element but the keyboard's.
    fn nodes(&self) -> impl Iterator<Item = roxmltree::Node<'a, 'input>> {
        self.root
            .descendants()
            .filter(|node| node.is_element() && node.attribute("visible") != Some("false"))
            .filter(|node| {
                !node
                    .ancestors()
                    .any(|above| self.keyboards.contains(&above.id()))
            })
    }

    /// The part of an element a touch would land on, if there is any.
    ///
    /// The hierarchy holds rows past the edge of the screen, under the
    /// keyboard, and scrolled behind a bar. Offering those would be offering a
    /// tap that lands on something else.
    fn within_reach(&self, node: &roxmltree::Node) -> Option<Bounds> {
        let mut bounds = parse_bounds(node).filter(|bounds| !is_flat(*bounds))?;
        if let Some(frame) = self.frame {
            let width = bounds.right - bounds.left;
            bounds.left = bounds.left.max(frame.left);
            bounds.right = bounds.right.min(frame.right);
            // The next page of a home screen peeks in by a sliver at most.
            if (bounds.right - bounds.left) * 4 < width {
                return None;
            }
            bounds.top = bounds.top.max(frame.top);
            bounds.bottom = bounds.bottom.min(frame.bottom);
            for (bar, over) in &self.bars {
                if !overlaps(bounds, *over) || node.ancestors().any(|above| above.id() == *bar) {
                    continue;
                }
                if over.top < i32::midpoint(frame.top, frame.bottom) {
                    bounds.top = bounds.top.max(over.bottom);
                } else {
                    bounds.bottom = bounds.bottom.min(over.top);
                }
            }
        }
        if let Some(keyboard) = self.keyboard_top {
            bounds.bottom = bounds.bottom.min(keyboard);
        }
        // A sliver is as likely to be missed as hit.
        (bounds.bottom - bounds.top >= 4).then_some(bounds)
    }

    /// What the screen says that is not the name of something to act on.
    fn notices(&self) -> Vec<Box<str>> {
        let said = self.nodes().filter(|node| {
            kind_of(node) == Some("StaticText")
                && self.within_reach(node).is_some()
                && !node
                    .ancestors()
                    .any(|above| kind_of(&above).is_some_and(|kind| HITTABLE.contains(&kind)))
        });
        once_each(said.filter_map(|node| label_of(&node)))
    }

    /// The controls the screen shows and will not let anything act on.
    fn refused(&self) -> Vec<Box<str>> {
        let off = self.nodes().filter(|node| {
            node.attribute("enabled") == Some("false")
                && kind_of(node).is_some_and(|kind| HITTABLE.contains(&kind))
                && self.within_reach(node).is_some()
        });
        once_each(off.filter_map(|node| {
            if is_editable(&node) {
                field_name(&node).map(Box::from)
            } else {
                own_texts(&node).into_iter().next()
            }
        }))
    }
}

/// Each thing said, once, up to [`MAX_NOTICES`].
fn once_each(said: impl Iterator<Item = Box<str>>) -> Vec<Box<str>> {
    let mut kept: Vec<Box<str>> = Vec::new();
    for words in said {
        if kept.len() >= MAX_NOTICES {
            break;
        }
        if !kept.contains(&words) {
            kept.push(words);
        }
    }
    kept
}

/// Whether a box has no area, as XCUITest reports an element not laid out.
const fn is_flat(bounds: Bounds) -> bool {
    bounds.right <= bounds.left || bounds.bottom <= bounds.top
}

const fn overlaps(one: Bounds, other: Bounds) -> bool {
    one.left < other.right
        && other.left < one.right
        && one.top < other.bottom
        && other.top < one.bottom
}

/// An attribute with something in it.
fn attribute<'a>(node: &roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attribute(name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// What a row is called, what it holds, and whether that is a secret.
///
/// `None` for an element with nothing to call it by.
fn described(
    node: &roxmltree::Node,
    lone_code_box: bool,
) -> Option<(Box<str>, Option<Box<str>>, bool)> {
    if is_editable(node) {
        let name = field_name(node);
        // UIKit reports an empty field's placeholder as its value.
        let holds = attribute(node, "value")
            .filter(|value| Some(*value) != attribute(node, "placeholderValue"));
        let is_password = kind_of(node) == Some("SecureTextField");
        let is_code = !is_password
            && holds.is_none_or(could_be_a_code)
            && match (name, attribute(node, "identifier")) {
                // An identifier is for the app's own tests, and rarely says
                // what the box is for.
                (None, identifier) if lone_code_box => !identifier.is_some_and(names_another_code),
                (name, identifier) => names_a_code(&format!(
                    "{} {}",
                    name.unwrap_or_default(),
                    identifier.unwrap_or_default()
                )),
            };
        let detail = match holds {
            None => "empty",
            // The code itself is as secret as a password, and not shown as
            // dots, so only that there is one is said.
            Some(_) if is_code => "filled in",
            Some(held) => held,
        };
        return Some((
            name.unwrap_or("text field").into(),
            Some(detail.into()),
            is_password || is_code,
        ));
    }
    let mut texts = own_texts(node).into_iter();
    let label = texts.next()?;
    let detail = state_of(node).map(Box::from).or_else(|| {
        // A button names itself from the words inside it, which are then in
        // the tree again.
        texts.find(|text| !label.contains(&**text))
    });
    Some((label, detail, false))
}

/// Whether what a field holds is short enough to be a code, however the app
/// spaces it out.
fn could_be_a_code(held: &str) -> bool {
    held.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .count()
        <= 10
}

/// What a field is called, as opposed to what it holds.
fn field_name<'a>(node: &roxmltree::Node<'a, '_>) -> Option<&'a str> {
    attribute(node, "label").or_else(|| attribute(node, "placeholderValue"))
}

/// Whether a control is on, or chosen.
fn state_of(node: &roxmltree::Node) -> Option<&'static str> {
    match (kind_of(node)?, attribute(node, "value")) {
        ("Switch" | "Toggle" | "CheckBox", Some("1")) => Some("on"),
        ("Switch" | "Toggle" | "CheckBox", Some("0")) => Some("off"),
        _ if attribute(node, "selected") == Some("true") => Some("selected"),
        _ => None,
    }
}

/// The element a tap should land on to act on this one.
///
/// SwiftUI draws a toggle as a switch as wide as the row, holding its words
/// and the real switch. A tap on the words does nothing.
fn touched<'a, 'input>(node: &roxmltree::Node<'a, 'input>) -> roxmltree::Node<'a, 'input> {
    inner_switch(node).unwrap_or(*node)
}

fn inner_switch<'a, 'input>(
    node: &roxmltree::Node<'a, 'input>,
) -> Option<roxmltree::Node<'a, 'input>> {
    (kind_of(node) == Some("Switch"))
        .then(|| {
            node.descendants()
                .skip(1)
                .find(|inner| kind_of(inner) == Some("Switch"))
        })
        .flatten()
}

/// Whether another row already speaks for this one: the switch inside a
/// switch, and the cell that only wraps a control and adds no words to it.
fn says_what_it_holds(node: &roxmltree::Node) -> bool {
    match kind_of(node) {
        Some("Switch") => node
            .ancestors()
            .skip(1)
            .any(|above| kind_of(&above) == Some("Switch")),
        Some("Cell") => {
            let mut says = Vec::new();
            collect_texts(node, &mut says, true);
            node.descendants().skip(1).any(|inner| {
                kind_of(&inner).is_some_and(|kind| HITTABLE.contains(&kind))
                    && (says.is_empty()
                        || attribute(&inner, "label")
                            .is_some_and(|label| says.iter().all(|said| &**said == label)))
            })
        }
        _ => false,
    }
}

fn is_editable(node: &roxmltree::Node) -> bool {
    kind_of(node).is_some_and(|kind| EDITABLE.contains(&kind))
}

/// The element type, with the `XCUIElementType` prefix stripped.
///
/// The type appears as the tag name, and is repeated in a `type` attribute;
/// either spelling is accepted because emitters differ on which they fill.
fn kind_of<'a>(node: &'a roxmltree::Node) -> Option<&'a str> {
    let raw = node
        .attribute("type")
        .unwrap_or_else(|| node.tag_name().name());
    raw.strip_prefix("XCUIElementType").or(Some(raw))
}

/// Offscreen and disabled elements are present in the hierarchy but cannot be
/// acted on, so offering them would be offering a choice that fails.
///
/// `hittable` is the semantically correct signal — it answers whether a real
/// touch would land on this element — but it costs a hit-test per element and
/// so is omitted from a page source unless explicitly requested. When it is
/// absent, `enabled && visible` is the usual approximation: `visible` speaks
/// only to occlusion, not to whether a touch is delivered.
fn is_actionable(node: &roxmltree::Node) -> bool {
    if !node.is_element() {
        return false;
    }
    if !kind_of(node).is_some_and(|kind| HITTABLE.contains(&kind)) && !is_card(node) {
        return false;
    }
    match node.attribute("hittable") {
        Some(hittable) => hittable == "true",
        None => {
            node.attribute("visible") != Some("false") && node.attribute("enabled") != Some("false")
        }
    }
}

/// Whether this is one app's card in the app switcher, which has no type of
/// its own and is told by its identifier.
fn is_card(node: &roxmltree::Node) -> bool {
    attribute(node, "identifier").is_some_and(|identifier| identifier.starts_with("card:"))
}

/// Where the card that lies over this one in the app switcher is.
fn next_card(node: &roxmltree::Node) -> Option<Bounds> {
    node.next_siblings()
        .skip(1)
        .find(is_card)
        .and_then(|card| parse_bounds(&card))
}

/// Every label under `node` that no nested actionable element has claimed.
///
/// A table cell carries its title and subtitle as child `StaticText` elements,
/// the same shape Android uses, so the same descent applies.
fn own_texts(node: &roxmltree::Node) -> Vec<Box<str>> {
    let mut texts = Vec::new();
    collect_texts(node, &mut texts, true);
    if texts.is_empty() {
        // A picture's name is often the file it came from, so it names a row
        // only when nothing else does, and an identifier only after that.
        texts.extend(
            node.descendants()
                .find_map(|inner| attribute(&inner, "label"))
                .or_else(|| attribute(node, "identifier"))
                .or_else(|| attribute(node, "name"))
                .map(Box::from),
        );
    }
    texts
}

fn collect_texts(node: &roxmltree::Node, out: &mut Vec<Box<str>>, is_root: bool) {
    // A control that is switched off still says its words for itself.
    if !is_root && kind_of(node).is_some_and(|kind| kind == "Image" || HITTABLE.contains(&kind)) {
        return;
    }
    if let Some(label) = label_of(node) {
        out.push(label);
    }
    for child in node.children() {
        collect_texts(&child, out, false);
    }
}

/// What this element says to a person.
///
/// `label` is the accessibility label, which is what VoiceOver reads. The
/// identifier is the developer's own, meant for lookup, so it reads like
/// `row-1` and is left to [`own_texts`] for an element with nothing else.
fn label_of(node: &roxmltree::Node) -> Option<Box<str>> {
    attribute(node, "label").map(Box::from)
}

/// XCUITest reports a frame as separate origin and size attributes.
///
/// The values are points and may be fractional, so each is rounded to the
/// nearest whole pixel rather than truncated: truncation biases every tap up
/// and to the left, which matters on a control near the edge of its bounds.
fn parse_bounds(node: &roxmltree::Node) -> Option<Bounds> {
    let read = |name: &str| to_pixels(node.attribute(name)?.trim().parse::<f64>().ok()?);
    Some(Bounds::from_origin_size(
        read("x")?,
        read("y")?,
        read("width")?,
        read("height")?,
    ))
}

/// Round a point measurement to a pixel, rejecting anything `i32` cannot hold.
///
/// A hierarchy is external input: infinity and NaN are not impossible, and a
/// saturating cast would turn them into a plausible-looking tap target.
fn to_pixels(value: f64) -> Option<i32> {
    let rounded = value.round();
    if !rounded.is_finite() {
        return None;
    }
    // Compared as f64 before converting, so the cast below cannot be lossy.
    if rounded < f64::from(i32::MIN) || rounded > f64::from(i32::MAX) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(rounded as i32)
}
