"""Read public Mercado Livre product details from an authorized Android profile."""
import re
import time
import xml.etree.ElementTree as ET

import device_host as host

PACKAGE = "com.mercadolibre"


def nodes():
    root = ET.fromstring(host.ui_hierarchy())
    if not any(n.get("package") == PACKAGE for n in root.iter("node")):
        raise host.DeviceError("marketplace_not_visible")
    return list(root.iter("node"))


def find(items, identifier):
    return next((n for n in items if n.get("resource-id", "").split("/")[-1] == identifier), None)


def click(node):
    if node is None:
        raise host.DeviceError("unsupported_screen")
    left, top, right, bottom = map(int, re.findall(r"\d+", node.get("bounds", "")))
    if right <= left or bottom <= top:
        raise host.DeviceError("unsupported_screen")
    host.tap((left + right) // 2, (top + bottom) // 2)


def wait_for(identifier, timeout=8):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        items = nodes()
        if find(items, identifier) is not None:
            return items
        if any(n.get("text") in ("Iniciar sessão", "Fazer login com o Google", "Continuar com Google") for n in items):
            raise host.DeviceError("auth_required")
        time.sleep(0.4)
    raise host.DeviceError("unsupported_screen")


def share_button(items):
    # The unlabelled share button follows WhatsApp in the product toolbar.
    anchor = next((n for n in items if n.get("content-desc") == "Compartilhar por WhatsApp"), None)
    if anchor is not None:
        bound = int(re.findall(r"\d+", anchor.get("bounds", ""))[2])
        for node in items:
            if node.get("class") != "android.widget.Button":
                continue
            left, top, _, bottom = map(int, re.findall(r"\d+", node.get("bounds", "")))
            if left > bound and top < 200 and bottom < 250:
                return node
    raise host.DeviceError("share_unavailable")


def read_listing(items):
    title = find(items, "header_component_title")
    if title is None or not title.get("text"):
        raise host.DeviceError("missing_title")
    selected = next((n for n in items if n.get("class") == "android.widget.RadioButton" and n.get("checked") == "true"), None)
    offer = selected.iter() if selected is not None else items
    prices = [n.get("content-desc", "") for n in offer if n.get("text", "").startswith("R$[space]") and not n.get("content-desc", "").startswith("Antes:")]
    amount = re.fullmatch(r"([\d.]+) Reais(?: e (\d{1,2}) Centavos)?", prices[0], re.I) if len(prices) == 1 else None
    price = None
    if amount:
        price = int(amount[1].replace(".", "")) * 100 + int(amount[2] or 0)
    return {"title": title.get("text"), "price_minor": price}


def search(query):
    if not isinstance(query, str) or not re.fullmatch(r"[A-Za-z0-9 .,_+\-]{1,100}", query) or not query.strip():
        raise host.DeviceError("invalid_query")
    with host.ADB_LOCK:
        host.launch_package(PACKAGE)
        time.sleep(1)
        items = nodes()
        if find(items, "header_component_title") is not None:
            host.key("back")
            time.sleep(1)
            items = nodes()
        if find(items, "top_bar_kit_core_search_input") is None:
            click(find(items, "top_bar_kit_core_search_text"))
        field = find(wait_for("top_bar_kit_core_search_input"), "top_bar_kit_core_search_input")
        if field.get("text"):
            host.shell("input keyevent KEYCODE_MOVE_END")
            host.shell("input keyevent " + " ".join(["KEYCODE_DEL"] * min(len(field.get("text")), 200)))
        host.type_text(query.strip())
        host.key("enter")
        time.sleep(2)
        results = wait_for("polycard_component")
        card = find(results, "polycard_component")
        click(card)
        time.sleep(1)
        detail = wait_for("header_component_title")
        listing = read_listing(detail)
        click(share_button(detail))
        time.sleep(1)
        copy = next((n for n in nodes() if n.get("text") == "Copiar link"), None)
        click(copy)
        time.sleep(1)
        toolbar = [n for n in nodes() if n.get("class") == "android.widget.Button" and n.get("bounds", "").startswith("[") and int(n.get("bounds").split(",")[1].split("]")[0]) < 200]
        if len(toolbar) != 4:
            raise host.DeviceError("unsupported_toolbar")
        click(toolbar[1])
        wait_for("top_bar_kit_core_search_input")
        host.shell("input keyevent KEYCODE_PASTE")
        time.sleep(0.5)
        field = find(nodes(), "top_bar_kit_core_search_input")
        url = field.get("text", "") if field is not None else ""
        host.key("back")
        host.key("back")
        if not re.fullmatch(r"https://meli\.la/[A-Za-z0-9]+", url):
            raise host.DeviceError("missing_link")
        listing["url"] = url
        return {"listings": [listing]}

