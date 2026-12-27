"""Mozilla's servers, with a small Firefox of our own on them."""
import hashlib, json

from web import Web

HOSTS = ["product-details.mozilla.org", "download-installer.cdn.mozilla.net"]
VERSION = "199.0.1"


class Mozilla(Web):
    def __init__(self, d, archive):
        self.data = archive
        self.sum = hashlib.sha512(archive).hexdigest()
        super().__init__(d, HOSTS)

    def answer(self, path):
        name = f"/pub/firefox/releases/{VERSION}"
        if path == "/1.0/firefox_versions.json":
            return json.dumps({"FIREFOX_ESR": "100.0esr", "LATEST_FIREFOX_VERSION": VERSION}).encode(), False
        if path == f"{name}/SHA512SUMS":
            return "".join(f"{self.sum}  linux-x86_64/{l}/firefox-{VERSION}.tar.xz\n" for l in ("de", "en-US")).encode(), False
        if path in (f"{name}/linux-x86_64/{l}/firefox-{VERSION}.tar.xz" for l in ("de", "en-US")):
            return self.data, True
