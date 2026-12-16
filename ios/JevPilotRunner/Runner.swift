import Foundation
import XCTest

/// Reads the Simulator's screen and touches it, for jev-pilot.
///
/// Apple lets only a UI test do either, so this is one: a single test that
/// answers requests on loopback until nobody has asked for anything in a
/// while. jev-pilot builds it with the Xcode on this Mac and starts it; see
/// `src/device/simulator.rs` for the other end.
final class Runner: XCTestCase {
    private let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
    private var apps: [String] = []
    private var front = "com.apple.springboard"
    private var alertIsUp = false
    private var keyboardIsUp = false
    private var switcherIsUp = false
    private var problem: String?
    /// The last screen read, when, and since when it has read the same.
    private var last = ""
    private var lastRead = Date.distantPast
    private var stillSince = Date.distantPast

    /// How long to stay up with nobody asking. Longer than a run waits for an
    /// answer to a question, and short enough not to be left behind all day.
    private static let idle: TimeInterval = 600

    override func setUp() {
        continueAfterFailure = true
    }

    /// A gesture that fails would fail the test. It is an answer instead.
    override func record(_ issue: XCTIssue) {
        // XCTest adds the whole screen to what it says, which is long and may
        // hold what nobody asked to see.
        let said = issue.compactDescription.split(separator: "\n").first.map(String.init) ?? ""
        let reason = said.components(separatedBy: " Event dispatch snapshot").first ?? said
        problem = String(reason.prefix(200))
    }

    func testServe() throws {
        let environment = ProcessInfo.processInfo.environment
        let token = try XCTUnwrap(environment["JEV_TOKEN"])
        let port = try XCTUnwrap(environment["JEV_PORT"].flatMap(UInt16.init))
        let about = json([
            "runner": "dev.jevpilot.runner", "key": environment["JEV_KEY"] ?? "",
            "simulator": environment["JEV_SIMULATOR"] ?? "",
        ])
        // The test must not end by itself: Xcode would then write a result
        // with every word typed. This file tells jev-pilot's script to end
        // Xcode instead.
        defer {
            if let done = environment["JEV_DONE"] {
                FileManager.default.createFile(atPath: done, contents: nil)
                Thread.sleep(forTimeInterval: 5)
                exit(0)
            }
        }

        let server = try Server(port: port)
        var lastAsked = Date()
        // Requests are answered here, on the test's own stack, because XCTest
        // spins this run loop itself while it waits for a screen.
        while Date().timeIntervalSince(lastAsked) < Self.idle {
            guard let exchange = server.next() else {
                RunLoop.current.run(mode: .default, before: Date().addingTimeInterval(0.01))
                continue
            }
            let request = exchange.request
            // Answered without the token, so that a caller can tell this is
            // the runner before showing it one.
            if (request.method, request.path) == ("GET", "/ping") {
                exchange.reply(200, about)
                continue
            }
            if request.token != token {
                exchange.reply(401, "unauthorized")
                continue
            }
            lastAsked = Date()
            switch (request.method, request.path) {
            case ("GET", "/screen"):
                do {
                    exchange.reply(200, try screen())
                } catch {
                    exchange.reply(500, "\(error.localizedDescription)")
                }
            case ("POST", "/quit"):
                exchange.reply(200, "bye")
                return
            case ("POST", "/action"):
                problem = nil
                let refusal = act(request.body) ?? problem
                exchange.reply(200, json(["success": refusal == nil, "reason": refusal ?? ""]))
            default:
                exchange.reply(404, "not found")
            }
        }
    }

    private func json(_ value: [String: Any]) -> String {
        guard let data = try? JSONSerialization.data(withJSONObject: value) else { return "{}" }
        return String(decoding: data, as: UTF8.self)
    }

    // MARK: - Reading

    private func app(_ bundle: String) -> XCUIApplication {
        bundle == "com.apple.springboard" ? springboard : XCUIApplication(bundleIdentifier: bundle)
    }

    /// The app in front. XCTest has no such question, so each app installed is
    /// asked whether it is, the last answer first.
    private func frontApp() -> String {
        // Under the switcher the app still counts as running in front.
        if switcherIsUp { return "com.apple.springboard" }
        if front != "com.apple.springboard", app(front).state == .runningForeground {
            return front
        }
        return apps.first { $0 != front && app($0).state == .runningForeground }
            ?? "com.apple.springboard"
    }

    /// The screen, and how long it has been still.
    ///
    /// XCTest reports no changes, so that is how long every reading has been
    /// the same. One that differs after a while of not looking may have been
    /// still for most of it, so it is read again a moment later.
    private func screen() throws -> String {
        let unwatched = Date().timeIntervalSince(lastRead) > 1
        if note(try read()) && unwatched {
            Thread.sleep(forTimeInterval: 0.2)
            _ = note(try read())
        }
        let still = Int(lastRead.timeIntervalSince(stillSince) * 1000)
        return "<XCUIElementTypeApplication quiet-ms=\"\(still)\"" + last
    }

    /// Keep a reading, and say whether it differs from the one before.
    private func note(_ screen: String) -> Bool {
        lastRead = Date()
        if screen == last { return false }
        last = screen
        stillSince = lastRead
        return true
    }

    /// The screen as XML, from its root's attributes on.
    private func read() throws -> String {
        front = frontApp()
        // A permission prompt is the home screen's, drawn over the app.
        let alert = springboard.alerts.firstMatch
        var failure: Error?
        // Between two screens there is a moment with no tree to read.
        for _ in 0..<4 {
            do {
                alertIsUp = alert.exists
                if alertIsUp {
                    let over = try alert.snapshot()
                    return document(springboard.frame, [over])
                }
                let root = try app(front).snapshot()
                return document(root.frame, root.children)
            } catch {
                failure = error
                Thread.sleep(forTimeInterval: 0.25)
                front = frontApp()
            }
        }
        throw failure ?? CocoaError(.featureUnsupported)
    }

    private func document(_ frame: CGRect, _ children: [XCUIElementSnapshot]) -> String {
        var xml = ""
        attribute("bundle-id", front, &xml)
        box(frame, &xml)
        xml += ">"
        keyboardIsUp = false
        children.forEach { write($0, &xml) }
        return xml + "</XCUIElementTypeApplication>"
    }

    private func write(_ element: XCUIElementSnapshot, _ xml: inout String) {
        let kind = element.elementType
        if kind == .keyboard { keyboardIsUp = true }
        let tag = "XCUIElementType" + (Self.kinds[kind] ?? "Other")
        xml += "<" + tag
        attribute("label", element.label, &xml)
        attribute("identifier", element.identifier, &xml)
        attribute("value", element.value.map { "\($0)" } ?? "", &xml)
        attribute("placeholderValue", element.placeholderValue ?? "", &xml)
        if !element.isEnabled { attribute("enabled", "false", &xml) }
        if element.isSelected { attribute("selected", "true", &xml) }
        box(element.frame, &xml)
        if element.children.isEmpty {
            xml += "/>"
        } else {
            xml += ">"
            element.children.forEach { write($0, &xml) }
            xml += "</" + tag + ">"
        }
    }

    private func box(_ frame: CGRect, _ xml: inout String) {
        for (name, value) in [
            ("x", frame.origin.x), ("y", frame.origin.y),
            ("width", frame.width), ("height", frame.height),
        ] {
            attribute(name, value.isFinite ? String(format: "%.1f", value) : "0", &xml)
        }
    }

    private func attribute(_ name: String, _ value: String, _ xml: inout String) {
        if value.isEmpty { return }
        xml += " " + name + "=\""
        for scalar in value.unicodeScalars {
            switch scalar {
            case "&": xml += "&amp;"
            case "<": xml += "&lt;"
            case "\"": xml += "&quot;"
            case "\n": xml += "&#10;"
            case "\t": xml += "&#9;"
            // The rest of these are not allowed in XML, however written.
            case _ where scalar.value < 0x20 || scalar.value == 0xFFFE || scalar.value == 0xFFFF: break
            default: xml.unicodeScalars.append(scalar)
            }
        }
        xml += "\""
    }

    private static let kinds: [XCUIElement.ElementType: String] = [
        .application: "Application", .group: "Group", .window: "Window", .sheet: "Sheet",
        .alert: "Alert", .dialog: "Dialog", .button: "Button", .radioButton: "RadioButton",
        .checkBox: "CheckBox", .disclosureTriangle: "DisclosureTriangle",
        .popUpButton: "PopUpButton", .comboBox: "ComboBox", .menuButton: "MenuButton",
        .toolbarButton: "ToolbarButton", .popover: "Popover", .keyboard: "Keyboard", .key: "Key",
        .navigationBar: "NavigationBar", .tabBar: "TabBar", .toolbar: "Toolbar",
        .statusBar: "StatusBar", .table: "Table", .collectionView: "CollectionView",
        .slider: "Slider", .pageIndicator: "PageIndicator",
        .progressIndicator: "ProgressIndicator", .activityIndicator: "ActivityIndicator",
        .segmentedControl: "SegmentedControl", .picker: "Picker", .pickerWheel: "PickerWheel",
        .switch: "Switch", .toggle: "Toggle", .link: "Link", .image: "Image", .icon: "Icon",
        .searchField: "SearchField", .scrollView: "ScrollView", .staticText: "StaticText",
        .textField: "TextField", .secureTextField: "SecureTextField", .datePicker: "DatePicker",
        .textView: "TextView", .menu: "Menu", .menuItem: "MenuItem", .menuBarItem: "MenuBarItem",
        .map: "Map", .webView: "WebView", .incrementArrow: "IncrementArrow",
        .decrementArrow: "DecrementArrow", .colorWell: "ColorWell", .cell: "Cell",
        .stepper: "Stepper", .tab: "Tab",
    ]

    // MARK: - Acting

    /// Carry out a gesture, and say why not when it could not be.
    private func act(_ body: Data) -> String? {
        guard let action = try? JSONSerialization.jsonObject(with: body) as? [String: Any],
            let command = action["cmd"] as? String
        else { return "not an action" }
        let at = point(action["x"] as? Double ?? 0, action["y"] as? Double ?? 0)
        let left = front
        // Moving about in the switcher stays in it.
        if !["apps", "swipe", "scroll"].contains(command) {
            switcherIsUp = command == "app_switcher"
        }
        switch command {
        case "tap": at.tap()
        case "double_tap": at.doubleTap()
        case "long_press": at.press(forDuration: 1)
        case "swipe": drag(from: action, by: action["direction"] as? String)
        case "scroll": scroll(action["direction"] as? String)
        case "type": return type(action, at)
        case "submit": typingInto().typeText("\n")
        case "home": goHome(from: left)
        case "app_switcher":
            let screen = springboard.frame
            point(screen.midX, screen.maxY - 2).press(
                forDuration: 0.05, thenDragTo: point(screen.midX, screen.height * 0.55),
                withVelocity: 400, thenHoldForDuration: 0.8)
        case "apps": apps = action["apps"] as? [String] ?? []
        case "launch": return launch(action["app"] as? String ?? "")
        default: return "no such action: \(command)"
        }
        return nil
    }

    /// A point on the screen. Touched through the home screen rather than the
    /// app: XCTest answers a permission prompt by itself when an app under it
    /// is touched, and the prompt is the run's to answer.
    private func point(_ x: Double, _ y: Double) -> XCUICoordinate {
        springboard.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: x, dy: y))
    }

    /// Pressed in the app switcher, Home only goes back to the last app, so it
    /// is pressed again when an app is still in front after a while.
    private func goHome(from app: String) {
        front = app
        for _ in 0..<2 {
            XCUIDevice.shared.press(.home)
            // For a moment after, the app still says it is in front.
            let until = Date().addingTimeInterval(2)
            repeat {
                front = frontApp()
                if front == "com.apple.springboard" { break }
                RunLoop.current.run(mode: .default, before: Date().addingTimeInterval(0.1))
            } while Date() < until
            if front == "com.apple.springboard" { return }
        }
    }

    private func drag(from action: [String: Any], by direction: String?) {
        let (x, y) = (action["x"] as? Double ?? 0, action["y"] as? Double ?? 0)
        let width = springboard.frame.width
        let to = direction == "left" ? max(x - width * 0.6, 4) : min(x + width * 0.6, width - 4)
        point(x, y).press(forDuration: 0.05, thenDragTo: point(to, y))
    }

    /// Scroll most of a view, holding at the end so that it stops there.
    private func scroll(_ direction: String?) {
        let screen = springboard.frame
        let (high, low) = (screen.height * 0.25, screen.height * (keyboardIsUp ? 0.5 : 0.75))
        let (from, to) = direction == "up" ? (high, low) : (low, high)
        point(screen.midX, from).press(
            forDuration: 0.05, thenDragTo: point(screen.midX, to),
            withVelocity: 900, thenHoldForDuration: 0.15)
    }

    private func launch(_ bundle: String) -> String? {
        if !apps.contains(bundle) { apps.append(bundle) }
        let wanted = app(bundle)
        wanted.activate()
        guard problem == nil, wanted.wait(for: .runningForeground, timeout: 20) else {
            return problem ?? "\(bundle) did not come to the front"
        }
        front = bundle
        return nil
    }

    /// Put text in the field at a point, in place of what it holds.
    private func type(_ action: [String: Any], _ at: XCUICoordinate) -> String? {
        guard let text = action["text"] as? String else { return "nothing to type" }
        let owner = typingInto()
        // The page may have moved since it was read. Typed with no field here,
        // the words would go to whichever was chosen before.
        guard let held = field(at: at.screenPoint, in: owner) else {
            return "there is no field there any more"
        }
        at.tap()
        // Typed after a tap that failed, a password would go to whichever
        // field was chosen before, and that one may show it.
        if problem != nil { return problem }
        // The field takes focus and the keyboard comes up. With a hardware
        // keyboard connected none does, so this is a wait and not a check.
        _ = owner.keyboards.firstMatch.waitForExistence(timeout: 2)
        if held {
            owner.typeKey("a", modifierFlags: .command)
            if problem != nil { return problem }
            if text.isEmpty { owner.typeText(XCUIKeyboardKey.delete.rawValue) }
        }
        if !text.isEmpty { owner.typeText(text) }
        return nil
    }

    /// Who the keyboard belongs to: the app in front, or a prompt over it.
    private func typingInto() -> XCUIApplication {
        front = frontApp()
        alertIsUp = springboard.alerts.firstMatch.exists
        return alertIsUp ? springboard : app(front)
    }

    /// Whether the field at a point holds something, or nothing when there is
    /// no field there.
    private func field(at point: CGPoint, in owner: XCUIApplication) -> Bool? {
        let fields: Set<XCUIElement.ElementType> = [
            .textField, .secureTextField, .searchField, .textView,
        ]
        func held(_ element: XCUIElementSnapshot) -> Bool? {
            if fields.contains(element.elementType), element.frame.contains(point) {
                let value = element.value as? String ?? ""
                return !value.isEmpty && value != element.placeholderValue
            }
            return element.children.lazy.compactMap(held).first
        }
        return (try? owner.snapshot()).flatMap(held)
    }
}
