"""Bundle a verified, unmodified Code OSS distribution for Windows x64."""
import hashlib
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
        destination = BUILD / "Folio-IDE-Code-OSS"
        if destination.exists():
            if destination.resolve() != destination or destination.is_symlink():
                raise ValueError("Unexpected IDE staging path")
            shutil.rmtree(destination)
        extracted.rename(destination)


if __name__ == "__main__":
    stage()
