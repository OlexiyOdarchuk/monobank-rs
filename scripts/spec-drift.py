#!/usr/bin/env python3
"""Download monobank's published API specs and detect when they change.

The SDK is written against these specs. When one changes, the code silently stops
matching the API, so each spec is pinned by a hash in specs/checksums.json (committed)
and a weekly CI job reports a change as an issue.

The specs themselves are written to specs/<name>.json (git-ignored): monobank's
documents, downloaded for reading while working on a crate.

Kinds of source:
  * raw        - a file served as is (corp-api YAML), hashed as served;
  * redoc      - a ReDoc page with the spec embedded (`__redoc_state`,
                 `__redoc_definition` or `window.__SPEC__`); the HTML around it changes
                 for reasons unrelated to the API, so the spec object is re-serialised
                 canonically before hashing;
  * portal:KEY - the monobank.ua docs portal, which serves its OpenAPI documents as JSON
                 from one endpoint (the only public source of the installment spec).

Not covered: the acquiring pages of the portal (monobank.ua/api-docs/acquiring) are
rendered on the server from a spec that is not published. The ReDoc acquiring page
pinned here lags behind them (no subscriptions, monopay keys, split, POS or T2P), so
acquiring needs a manual check against the portal.

Usage:  spec-drift.py           download, compare with the pins (exit 1 on a change)
        spec-drift.py --update  download and record the current hashes as the pins
"""
import hashlib
import json
import pathlib
import re
import sys
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
SPECS = ROOT / "specs"
CHECKSUMS = SPECS / "checksums.json"
UA = "monobank-rs spec-drift check (+https://github.com/OlexiyOdarchuk/monobank-rs)"

SOURCES = {
    "corp-api": ("https://corp-api.monobank.ua/client-specification.yaml", "raw"),
    "personal": ("https://api.monobank.ua/docs/index.html", "redoc"),
    "acquiring": ("https://api.monobank.ua/docs/acquiring.html", "redoc"),
    "corporate": ("https://api.monobank.ua/docs/corporate.html", "redoc"),
    "openbanking": ("https://ob.mono.bank/", "redoc"),
    "installment": ("https://monobank.ua/api-front/openapi/specs", "portal:chast"),
}


def fetch(url: str) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=60) as resp:
        return resp.read()


def redoc_spec(html: str) -> dict:
    """Pull the OpenAPI document out of a ReDoc page."""
    decoder = json.JSONDecoder()
    m = re.search(r"__redoc_definition\s*=\s*|window\.__SPEC__\s*=\s*", html)
    if m:
        spec, _ = decoder.raw_decode(html, html.index("{", m.end()))
        return spec
    m = re.search(r"__redoc_state\s*=\s*", html)
    if not m:
        raise ValueError("no embedded spec found in the page")
    state, _ = decoder.raw_decode(html, html.index("{", m.end()))
    return state["spec"]["data"]


def portal_spec(body: bytes, key: str) -> dict:
    for entry in json.loads(body)["result"]["specs"]:
        if entry.get("key") == key:
            return entry["spec"]
    raise ValueError(f"no spec with key {key!r} on the portal")


def digest(name: str) -> tuple[str, str]:
    url, kind = SOURCES[name]
    body = fetch(url)
    if kind == "raw":
        (SPECS / f"{name}.yaml").write_bytes(body)
        version = re.search(rb"^\s+version:\s*['\"]?([^'\"\n]+)", body, re.M)
        return hashlib.sha256(body).hexdigest(), version.group(1).decode() if version else ""
    if kind.startswith("portal:"):
        spec = portal_spec(body, kind.split(":", 1)[1])
    else:
        spec = redoc_spec(body.decode("utf-8", "replace"))
    (SPECS / f"{name}.json").write_text(json.dumps(spec, indent=1, ensure_ascii=False))
    canonical = json.dumps(spec, sort_keys=True, ensure_ascii=False).encode()
    return hashlib.sha256(canonical).hexdigest(), str(spec.get("info", {}).get("version", "")).strip()


def main() -> int:
    update = "--update" in sys.argv
    SPECS.mkdir(exist_ok=True)
    known = json.loads(CHECKSUMS.read_text()) if CHECKSUMS.exists() else {}
    current, drifted, failed, unpinned = {}, [], [], []
    for name in SOURCES:
        try:
            sha, version = digest(name)
        except Exception as exc:  # noqa: BLE001 - any failure is worth reporting
            print(f"{name:12} ERROR     {exc}")
            failed.append(name)
            # Keep the old pin: a failed download says nothing about the spec, and
            # dropping it would make the next run report the source as new.
            if name in known:
                current[name] = known[name]
            continue
        current[name] = {"sha256": sha, "version": version}
        was = known.get(name, {})
        if update:
            print(f"{name:12} recorded  {sha[:16]}  version={version or 'n/a'}")
        elif not was:
            # A source without a pin is never checked: fail until someone records it.
            print(f"{name:12} NEW       {sha[:16]}  version={version or 'n/a'} (no pin)")
            unpinned.append(name)
        elif was.get("sha256") != sha:
            print(f"{name:12} CHANGED   {was.get('sha256', '')[:16]} -> {sha[:16]}"
                  f"  version {was.get('version') or 'n/a'} -> {version or 'n/a'}")
            drifted.append(name)
        else:
            print(f"{name:12} unchanged {sha[:16]}  version={version or 'n/a'}")
    if update:
        CHECKSUMS.write_text(json.dumps(current, indent=2, ensure_ascii=False) + "\n")
        print(f"\nwrote {CHECKSUMS.relative_to(ROOT)}")
    if drifted and not update:
        print("\nA published spec changed. Check the affected crate against it (specs/ has")
        print("the new one), then record the pins: python3 scripts/spec-drift.py --update")
    if unpinned:
        print(f"\nNo pin for: {', '.join(unpinned)}. Record it: python3 scripts/spec-drift.py --update")
    if failed:
        print(f"\nCould not download or read: {', '.join(failed)}. Their pins are not changed.")
        print("Run again; if it keeps failing, the page format may have changed.")
    return 1 if failed or ((drifted or unpinned) and not update) else 0


if __name__ == "__main__":
    sys.exit(main())
