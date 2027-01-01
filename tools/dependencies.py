"""Check internal Cargo boundaries and emit an all-target CycloneDX inventory."""

import json
from pathlib import Path
import subprocess
import tomllib

RULES = {
    "drift": "browser-host cli engine grabber ipc platform ui update",
    "core": "",
    "http": "core",
    "store": "core",
    "media": "core http store",
    "engine": "core store http media ftp",
    "ftp": "core http store",
    "grabber": "core http",
    "browser-host": "core ipc http",
    "cli": "engine core ipc grabber",
    "ipc": "core",
    "platform": "core ipc",
    "update": "core",
    "ui": "core ipc",
    "testkit": "core",
}


def check_graph(packages, members):
    failures = []
    for p in packages:
        if p["id"] not in members:
            continue
        name = p["name"].removeprefix("drift-")
        if name not in RULES:
            failures.append(f"Missing graph rule for {name}")
            continue
        allowed = {"drift-" + dep for dep in RULES[name].split()}
        for dep in p["dependencies"]:
            # Range recovery tests share the desktop fixture server. Keep it
            # out of both production binaries and build scripts.
            if (
                name in ("drift", "engine")
                and dep["name"] == "drift-testkit"
                and dep["kind"] == "dev"
            ):
                continue
            if dep["source"] is None and dep["name"] not in allowed:
                failures.append(f"{name} cannot depend on {dep['name']}")
    if failures:
        raise SystemExit("\n".join(failures))


def inventory(data):
    lock = tomllib.loads(Path("Cargo.lock").read_text())
    checksums = {
        (p["name"], p["version"]): p["checksum"]
        for p in lock["package"]
        if "checksum" in p
    }
    packages = {p["id"]: p for p in data["packages"]}

    def ref(identifier):
        p = packages[identifier]
        return f"pkg:cargo/{p['name']}@{p['version']}"

    components = []
    for p in packages.values():
        component = {
            "type": "application" if p["name"] == "drift" else "library",
            "name": p["name"],
            "version": p["version"],
            "bom-ref": ref(p["id"]),
            "purl": ref(p["id"]),
        }
        if p["license"]:
            component["licenses"] = [{"expression": p["license"].replace("/", " OR ")}]
        if p["source"] is not None:
            checksum = checksums[(p["name"], p["version"])]
            component["hashes"] = [{"alg": "SHA-256", "content": checksum}]
        else:
            component["licenses"] = [
                {"license": {"name": "Drift LICENSE with project addendum"}}
            ]
        components.append(component)
    return {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "components": components,
        "dependencies": [
            {"ref": ref(n["id"]), "dependsOn": [ref(k) for k in n["dependencies"]]}
            for n in data["resolve"]["nodes"]
        ],
    }


if __name__ == "__main__":
    data = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--locked", "--format-version", "1"]
        )
    )
    check_graph(data["packages"], data["workspace_members"])
    bom = inventory(data)
    output = Path("dist/drift.cdx.json")
    output.parent.mkdir(exist_ok=True)
    output.write_text(json.dumps(bom, indent=2) + "\n")
    print(
        f"Checked {len(data['workspace_members'])} crates and wrote {len(bom['components'])} components"
    )
