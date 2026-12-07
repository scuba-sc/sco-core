<!-- Template for the release-block named download-core-verify; edit here, then run tools/release_docs.py --write. -->
```sh
unset SDK_DIR
: "${TAG:?Set TAG to the published release tag}"
: "${ARCHIVE:?Set ARCHIVE to the core archive name from that release}"
env -u GITHUB_TOKEN -u GH_TOKEN gh release download "$TAG" -R scuba-sc/sco-core -p "$ARCHIVE" -p SHA256SUMS &&
python3 - "$ARCHIVE" <<'PY' &&
import hashlib
from pathlib import Path
import zipfile
import sys
archive = Path(sys.argv[1])
entries = dict(line.split(None, 1)[::-1] for line in Path("SHA256SUMS").read_text().splitlines() if line.strip())
if hashlib.sha256(archive.read_bytes()).hexdigest() != entries[archive.name]:
    raise SystemExit("SHA256 mismatch: stop; do not extract or build")
if Path(archive.stem).exists():
    raise SystemExit("Extraction destination already exists; choose an empty directory")
with zipfile.ZipFile(archive) as sdk:
    sdk.extractall(".")
print(archive.name + ": SHA256 OK")
PY
SDK_DIR="$PWD/${ARCHIVE%.zip}"
```
