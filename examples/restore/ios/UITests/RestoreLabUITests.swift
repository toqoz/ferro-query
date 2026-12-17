import XCTest

final class RestoreLabUITests: XCTestCase {
    override func setUp() {
        super.setUp()
        continueAfterFailure = false
    }

    @MainActor
    func testDuplicateProductHasSeparateEditsAndPopForgetsOnlyTheTopEntry() {
        let lab = Lab()
        lab.tap("open42")
        lab.edit("111")
        lab.tap("again")
        lab.edit("222")
        lab.relaunch()
        lab.expect("222")
        lab.back()
        lab.expect("111")
        lab.tap("again")
        lab.expectEmpty()
    }

    @MainActor
    func testSheetAndCustomPanelRestoreAndDismissIndependently() {
        let lab = Lab()
        lab.tap("open42")
        lab.edit("111")
        for (open, close) in [("sheet", "dismissSheet"), ("panel", "dismissPanel")] {
            lab.tap(open)
            lab.expectEmpty()
            lab.edit("333")
            lab.relaunch()
            lab.expect("333")
            lab.tap(close)
            lab.expect("111")
            lab.tap(open)
            lab.expectEmpty()
            lab.tap(close)
        }
    }

    @MainActor
    func testRestoresSelectedTabAndSplitSelectionWithoutLosingTheOtherStack() {
        let lab = Lab()
        lab.tap("open42")
        lab.edit("111")
        lab.tap("Browse")
        lab.tap("select42")
        lab.edit("444")
        lab.relaunch()
        lab.expect("444")
        lab.tap("Catalog")
        lab.expect("111")
        lab.tap("Browse")
        lab.expect("444")
    }

    @MainActor
    func testNewPostRestoresOnlyTheCurrentVisitAndKeepsTextUntilDismissed() {
        let lab = Lab(holdDismissal: true)
        lab.tap("newPost")
        lab.edit("123", in: "postText")
        lab.relaunch()
        lab.expect("123", in: "postText")
        lab.tap("sendAndNew")
        lab.expectEmpty("postText")
        lab.edit("456", in: "postText")
        lab.tap("discardPost")
        // The navigation has already changed and SwiftUI has redrawn the form.
        lab.waitForButton("finishDismissal")
        lab.expect("456", in: "postText")
        lab.tap("finishDismissal")
        lab.tap("newPost")
        lab.expectEmpty("postText")
    }

    @MainActor
    func testBackgroundFlushWithoutWaitingForDebounce() {
        // The app uses a five-minute field-debounce deadline for this test,
        // so only the lifecycle flush should save the recent edit.
        let lab = Lab(testBackgroundFlush: true)
        lab.tap("open42")
        lab.waitForSave()
        lab.edit("123", waitForSave: false)
        lab.waitForPendingSave()
        XCUIDevice.shared.press(.home)
        lab.app.activate()
        lab.waitForSave()
        lab.relaunch()
        lab.expect("123")
    }

    @MainActor
    func testPostEditedBeforeRegistrationKeepsItsDraftThroughRelaunch() {
        let lab = Lab(deferPostRegistration: true)
        lab.tap("newPost")
        lab.waitForButton("registerPost")
        lab.edit("123", in: "postText", waitForSave: false)
        lab.tap("registerPost")
        lab.expect("123", in: "postText")
        lab.waitForSave()
        lab.relaunch()
        lab.expect("123", in: "postText")
    }
}

extension RestoreLabUITests {
    /// The window ID comes from the scene session, as in a shipping app. The
    /// system keeps the session when it terminates a suspended app, so the
    /// window restores. A user-closed session is discarded instead; UI tests
    /// cannot close a scene in the app switcher, so that path is checked by
    /// the Swift storage tests.
    @MainActor
    func testSceneSessionWindowRestoresAfterTerminationInBackground() {
        let lab = Lab(sceneManaged: true)
        lab.tap("open42")
        let text = String(UUID().uuidString.prefix(6))
        lab.edit(text)
        let before = lab.diagnostics()
        XCUIDevice.shared.press(.home)
        // The system saves scene storage while the app moves to the background,
        // at a time it does not guarantee. Under UI testing the app stays in
        // the background without being suspended, so wait for the background
        // state and then leave the system time to save before terminating.
        XCTAssertTrue(lab.app.wait(for: .runningBackground, timeout: 30)
                      || lab.app.state == .runningBackgroundSuspended,
                      "The app did not enter the background. \(before)")
        sleep(10)
        lab.relaunch()
        // A query timeout below means the relaunched app stopped responding,
        // not that the window failed to restore.
        let after = lab.diagnostics()
        let restored = lab.app.windows.textFields.matching(
            NSPredicate(format: "identifier == 'name' AND value == %@", text)
        ).firstMatch
        let found = restored.waitForExistence(timeout: 45)
        XCTAssertTrue(found, "Not restored. Before: \(before) After: \(after)")
    }
}

@MainActor
private struct Lab {
    let app = XCUIApplication()

    init(holdDismissal: Bool = false, deferPostRegistration: Bool = false, sceneManaged: Bool = false,
         testBackgroundFlush: Bool = false) {
        if sceneManaged {
            // The scene session can outlive a previous run. A fresh owner keeps
            // its checkpoint out of this test; relaunches reuse the same owner.
            app.launchEnvironment["RESTORE_LAB_OWNER"] = UUID().uuidString
            app.launchEnvironment["RESTORE_LAB_DIAGNOSTICS"] = "1"
        } else {
            app.launchEnvironment["RESTORE_LAB_SCENE"] = UUID().uuidString
        }
        if holdDismissal { app.launchArguments.append("-holdDismissal") }
        if deferPostRegistration { app.launchArguments.append("-deferPostRegistration") }
        if testBackgroundFlush { app.launchArguments.append("-testBackgroundFlush") }
        app.launch()
    }

    func diagnostics() -> String {
        let label = app.staticTexts["diagnostics"].firstMatch
        return label.waitForExistence(timeout: 10) ? label.label : "unavailable"
    }

    func relaunch() {
        app.terminate()
        app.launch()
    }

    @discardableResult
    func waitForButton(_ id: String) -> XCUIElement {
        // A tab can be at the top or bottom of the window.
        ready(app.windows.buttons[id].firstMatch)
    }

    func tap(_ id: String) {
        waitForButton(id).tap()
    }

    func back() {
        ready(app.navigationBars.buttons.firstMatch).tap()
    }

    func edit(_ text: String, in id: String = "name", waitForSave: Bool = true) {
        let field = ready(app.windows.textFields[id].firstMatch)
        field.tap()
        field.typeText(text)
        tap("Done")
        expect(text, in: id)
        if waitForSave { self.waitForSave() }
    }

    func waitForSave() {
        _ = ready(app.windows.staticTexts["saved"].firstMatch)
    }

    func waitForPendingSave() {
        _ = ready(app.windows.staticTexts["Saving…"].firstMatch)
    }

    func expect(_ text: String, in id: String = "name") {
        // Match in one snapshot. During a tab change both editors can briefly
        // exist, and the test runner can take several seconds per UI query.
        let field = app.windows.textFields.matching(
            NSPredicate(format: "identifier == %@ AND value == %@", id, text)
        ).firstMatch
        _ = ready(field)
    }

    func expectEmpty(_ id: String = "name") {
        let field = app.windows.textFields.matching(
            NSPredicate(format: "identifier == %@ AND (value == nil OR value == '' OR value == %@)",
                        id, id == "name" ? "Product name" : "Post text")
        ).firstMatch
        _ = ready(field)
    }

    private func ready(_ element: XCUIElement) -> XCUIElement {
        XCTAssertTrue(element.waitForExistence(timeout: 45), "Missing \(element)")
        return element
    }
}
