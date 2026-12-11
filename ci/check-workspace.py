"""Check the crate boundaries in section 4.2 of the IDM parity plan."""

import json
import subprocess
import sys

metadata = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--format-version", "1", "--no-deps"],
    text=True,
))
members = {
    package["name"]: package for package in metadata["packages"]
    if package["id"] in metadata["workspace_members"]
}
edges = {
    name: {dependency["name"] for dependency in package["dependencies"]
           if dependency.get("path") and dependency["name"] in members}
    for name, package in members.items()
}

checks = [
    ("drift-core", edges["drift-core"]),
    ("drift-ui", edges["drift-ui"] - {"drift-core", "drift-ipc"}),
]
pending = list(edges["drift-engine"])
visited = set()
while pending:
    current = pending.pop()
    if current not in visited:
        visited.add(current)
        pending.extend(edges[current])
checks.append(("drift-engine", visited & {"drift-ui"}))

for name, unexpected in checks:
    if unexpected:
        print(f"{name} has unexpected workspace dependencies: {', '.join(sorted(unexpected))}",
              file=sys.stderr)
sys.exit(any(unexpected for _, unexpected in checks))
