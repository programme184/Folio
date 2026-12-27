"""Bundle a verified Code OSS distribution for Windows x64."""
import ctypes
import hashlib
import json
import struct
import subprocess
import os
from pathlib import Path
import shutil
import tempfile
import urllib.request
import zipfile

VERSION = "1.143.17232"
DIGEST = "a1090868af8ac0ac04c22d79fdd02246fa115a78daf38a741d8db06df1753c1d"
URL = f"https://github.com/VSCodium/vscodium/releases/download/{VERSION}/VSCodium-win32-x64-{VERSION}.zip"
BUILD = Path(__file__).resolve().parents[1] / "electron/build"


def brand_ide(extracted):
    """Apply the Folio IDE taskbar identity only to the verified staging copy."""
    tree = BUILD / "ide-tree"
    icon = (tree / "folio-tree.ico").read_bytes()
    app = extracted / "resources/app"
    (app / "resources/win32/code.ico").write_bytes(icon)
    for size in (70, 150):
        shutil.copyfile(tree / f"tree-{size}.png", app / f"resources/win32/code_{size}x{size}.png")
    product = app / "product.json"
    data = json.loads(product.read_text(encoding="utf8"))
    data["win32AppUserModelId"] = "io.github.programme184.Folio.IDE"
    product.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf8")

    subprocess.run(["node", str(BUILD.parent / "scripts/patch-ide-workbench.mjs"), str(app)], check=True)
    embed_ide_icon(extracted / "VSCodium.exe", icon)


def embed_ide_icon(executable, icon):
    # Replace the executable's primary icon group and its RT_ICON images.
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    begin = kernel.BeginUpdateResourceW
    begin.restype = ctypes.c_void_p
    handle = ctypes.c_void_p(begin(str(executable), False))
    if not handle:
        raise ctypes.WinError(ctypes.get_last_error())

    def update(kind, index, blob):
        if not kernel.UpdateResourceW(handle, kind, index, 1033, blob, len(blob)):
            raise ctypes.WinError(ctypes.get_last_error())

    try:
        group = bytearray(icon[:6])
        for i in range(struct.unpack_from("<H", icon, 4)[0]):
            entry = 6 + i * 16
            size, offset = struct.unpack_from("<II", icon, entry + 8)
            update(3, i + 1, icon[offset:offset + size])
            group.extend(icon[entry:entry + 12] + struct.pack("<H", i + 1))
        update(14, 1, bytes(group))
    except BaseException:
        kernel.EndUpdateResourceW(handle, True)
        raise
    if not kernel.EndUpdateResourceW(handle, False):
        raise ctypes.WinError(ctypes.get_last_error())


def stage():
    BUILD.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=BUILD) as tmp:
        archive = Path(os.environ.get("FOLIO_IDE_ZIP") or Path(tmp) / "ide.zip")
        if not archive.exists():
            urllib.request.urlretrieve(URL, archive)
        with archive.open("rb") as handle:
            if hashlib.file_digest(handle, "sha256").hexdigest() != DIGEST:
                raise ValueError("VSCodium download failed verification")
        extracted = Path(tmp) / "ide"
        with zipfile.ZipFile(archive) as bundle:
            bundle.extractall(extracted)
        if not (extracted / "VSCodium.exe").is_file():
            raise ValueError("Missing VSCodium.exe")
        brand_ide(extracted)
        destination = BUILD / "Folio-IDE-Code-OSS"
        if destination.exists():
            if destination.resolve() != destination or destination.is_symlink():
                raise ValueError("Unexpected IDE staging path")
            shutil.rmtree(destination)
        extracted.rename(destination)


if __name__ == "__main__":
    stage()
