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
}

@MainActor
private struct Lab {
    let app = XCUIApplication()

    init() {
        app.launchEnvironment["RESTORE_LAB_SCENE"] = UUID().uuidString
        app.launch()
    }

    func relaunch() {
        app.terminate()
        app.launch()
    }

    func tap(_ id: String) {
        // A tab can be at the top or bottom of the window.
        ready(app.windows.buttons[id].firstMatch).tap()
    }

    func back() {
        ready(app.navigationBars.buttons.firstMatch).tap()
    }

    func edit(_ text: String) {
        let field = ready(app.windows.textFields["name"].firstMatch)
        field.tap()
        field.typeText(text)
        tap("Done")
        expect(text)
        _ = ready(app.windows.staticTexts["saved"].firstMatch)
    }

    func expect(_ text: String) {
        let field = ready(app.windows.textFields["name"].firstMatch)
        let matches = XCTNSPredicateExpectation(
            predicate: NSPredicate(format: "value == %@", text), object: field
        )
        XCTAssertEqual(XCTWaiter.wait(for: [matches], timeout: 5), .completed,
                       "Expected \(text), got \(String(describing: field.value))")
    }

    func expectEmpty() {
        let field = ready(app.windows.textFields["name"].firstMatch)
        let value = field.value as? String ?? ""
        XCTAssertTrue(value.isEmpty || value == "Product name", "Unexpected draft \(value)")
    }

    private func ready(_ element: XCUIElement) -> XCUIElement {
        XCTAssertTrue(element.waitForExistence(timeout: 10), "Missing \(element)")
        return element
    }
}
