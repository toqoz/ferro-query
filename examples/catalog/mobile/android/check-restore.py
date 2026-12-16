"""Run only on a dedicated emulator with a fresh Catalog install."""
import re
import subprocess
import time
from xml.etree import ElementTree

PACKAGE = "dev.whit.catalog"
PRODUCT = "Product 100500"


def shell(*args):
    return subprocess.check_output(["adb", "shell", *map(str, args)], text=True, timeout=35).strip()


def launch():
    shell("am", "start", "-W", "-a", "android.intent.action.MAIN", "-c",
          "android.intent.category.LAUNCHER", "-f", "0x10200000", "-n",
          PACKAGE + "/.MainActivity", "--ez", "restore", "true")


def wait_for(name, predicate):
    deadline = time.monotonic() + 45
    visible = []
    while time.monotonic() < deadline:
        dump = shell("uiautomator", "dump", "/sdcard/whit-catalog.xml")
        if "dumped" in dump:
            screen = ElementTree.fromstring(shell("cat", "/sdcard/whit-catalog.xml"))
            visible = [(item.get("class"), item.get("text")) for item in screen.iter("node")
                       if item.get("package") == PACKAGE and item.get("text")]
            for item in screen.iter("node"):
                if item.get("package") == PACKAGE and predicate(item):
                    return item
        time.sleep(0.2)
    raise RuntimeError(f"Timed out waiting for {name}. Visible Catalog nodes: {visible}")


def tap(item):
    left, top, right, bottom = map(int, re.findall(r"\d+", item.get("bounds")))
    shell("input", "tap", (left + right) // 2, (top + bottom) // 2)


def editor():
    return wait_for("product editor", lambda node:
                    node.get("class") == "android.widget.EditText" and PRODUCT in node.get("text", ""))


def open_product():
    wait_for("connected session", lambda node: node.get("text") == "Sync +10")
    tap(wait_for("product", lambda node: PRODUCT in node.get("text", "")))


def restart_in_background():
    # Preserve the task, kill its background process and verify a new PID.
    pid = shell("pidof", PACKAGE)
    shell("input", "keyevent", "KEYCODE_HOME")
    for _ in range(30):
        shell("am", "kill", PACKAGE)
        if subprocess.run(["adb", "shell", "pidof", PACKAGE], capture_output=True).returncode == 1:
            break
        time.sleep(0.5)
    else:
        raise RuntimeError("Catalog stayed alive after Home")
    launch()
    assert shell("pidof", PACKAGE) != pid


def hide_keyboard():
    if "mInputShown=true" in shell("dumpsys", "input_method"):
        shell("input", "keyevent", "KEYCODE_BACK")


def button(label):
    return wait_for(label, lambda node: node.get("text") == label)


def post_field(expected=""):
    button("Discard")
    field = wait_for("post body", lambda node: node.get("class") == "android.widget.EditText"
                     and "Search" not in node.get("text", ""))
    # Ignore the accessibility label but require an exact match on the typed digits.
    assert re.sub(r"\D", "", field.get("text", "")) == expected, field.get("text")
    return field


if __name__ == "__main__":
    launch()
    open_product()
    tap(editor())
    shell("input", "keyevent", "KEYCODE_MOVE_END")
    shell("input", "text", "756")
    # Some Compose versions include the label in the accessibility text.
    typed = PRODUCT + "756"
    assert typed in editor().get("text")
    restart_in_background()
    assert typed in editor().get("text")
    hide_keyboard()
    shell("input", "keyevent", "KEYCODE_BACK")
    open_product()
    assert typed not in editor().get("text")
    print("Restored the edit after process death and cleared it on dismissal")

    shell("input", "keyevent", "KEYCODE_BACK")
    button("Sync +10")
    tap(button("New post"))
    tap(post_field())
    shell("input", "text", "123")
    post_field("123")
    restart_in_background()
    post_field("123")
    hide_keyboard()
    tap(button("Send & new"))
    tap(post_field())
    shell("input", "text", "456")
    post_field("456")
    hide_keyboard()
    tap(button("Discard"))
    button("Sync +10")
    tap(button("New post"))
    post_field()
    print("Restored only the active post and started fresh after send and discard")
