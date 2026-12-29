"""Compare each publishable workspace package with its latest stable release."""
import json
import subprocess
import time
import urllib.error
import urllib.request


def baseline(versions, repository):
    # A name on crates.io can belong to another project before our first release.
    stable = (v["num"] for v in versions if not v["yanked"] and "-" not in v["num"]
              and v["repository"] == repository)
    return max(stable, key=lambda s: tuple(map(int, s.split("+")[0].split("."))), default=None)


def releases(name):
    request = urllib.request.Request(
        f"https://crates.io/api/v1/crates/{name}",
        headers={"User-Agent": "monobank-rs CI (https://github.com/OlexiyOdarchuk/monobank-rs)"},
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return json.load(response)["versions"]
    except urllib.error.HTTPError as error:
        if error.code != 404:
            raise
        return []


def main():
    metadata = subprocess.check_output(["cargo", "metadata", "--format-version", "1",
                                        "--no-deps", "--locked"])
    for package in json.loads(metadata)["packages"]:
        if package["publish"] == []:
            continue
        name = package["name"]
        time.sleep(1)  # Stay within the crates.io API request budget.
        version = baseline(releases(name), package["repository"])
        if version is None:
            print(f"{name}: no stable release of this project yet", flush=True)
            continue
        subprocess.run(["cargo", "semver-checks", "-p", name, "--baseline-version", version],
                       check=True)


if __name__ == "__main__":
    main()
