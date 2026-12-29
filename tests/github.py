"""The place where Candor's downloads are, with a Windows file on it."""
from web import Web

HOSTS = ["github.com", "release-assets.githubusercontent.com"]


class GitHub(Web):
    def __init__(self, d, data):
        self.data = data
        super().__init__(d, HOSTS)

    def answer(self, path):
        name = path.split("/")[-1].split("?")[0]
        if name != "windows.img":
            return None
        # it sends everybody on to another server, with a long address
        return (self.data, True) if path.startswith("/files/") else f"https://{HOSTS[1]}/files/{name}?sig=a%2Fb"
