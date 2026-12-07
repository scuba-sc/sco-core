<!-- Template for the release-block named build-core-kit; edit here, then run tools/release_docs.py --write. -->
```sh
(
set -e
: "${SDK_DIR:?Set SDK_DIR from a successful extraction before building}"
cmake -S "$SDK_DIR" -B sdk-build -DCMAKE_BUILD_TYPE=Release
cmake --build sdk-build --config Release
cmake --install sdk-build --config Release --prefix sdk-out
python3 - "$SDK_DIR" <<'PY'
from pathlib import Path
import shutil
import sys
shutil.copytree(Path(sys.argv[1]) / 'template', 'first_plugin')
for name in ('plugin.c', 'plugin.ini', 'CMakeLists.txt'):
    path = Path('first_plugin') / name
    path.write_text(path.read_text().replace('my_plugin', 'first_plugin'))
PY
cmake -S first_plugin -B first-plugin-build -DSCO_SDK="$SDK_DIR" -DCMAKE_BUILD_TYPE=Release
cmake --build first-plugin-build --config Release
cmake --install first-plugin-build --config Release --prefix first-plugin-out
)
```
