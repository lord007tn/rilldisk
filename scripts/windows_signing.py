"""Optional signing for release staging only. Never exports a private key."""
import re
import subprocess
from urllib.parse import urlsplit


def options(parser):
    parser.add_argument("--sign-thumbprint", help="Current User certificate thumbprint")
    parser.add_argument("--timestamp-url", help="RFC 3161 timestamp service for signed packages")
    parser.add_argument("--signtool", default="signtool.exe", help="Windows SDK SignTool executable")


def sign(path, args):
    thumb = args.sign_thumbprint
    url = args.timestamp_url
    if thumb is None and url is None:
        return
    if not re.fullmatch("[0-9a-fA-F]{40}", thumb or ""):
        raise ValueError("Signing requires a 40-character certificate thumbprint")
    endpoint = urlsplit(url or "")
    if (endpoint.scheme not in ("http", "https") or not endpoint.hostname or endpoint.username is not None
            or endpoint.password is not None or endpoint.fragment):
        raise ValueError("Set --timestamp-url to the publisher's RFC 3161 timestamp service")
    if path.suffix.lower() not in (".exe", ".msi") or not path.is_file():
        raise ValueError("Sign only a staged Windows executable or MSI")
    subprocess.run([args.signtool, "sign", "/sha1", thumb, "/fd", "SHA256",
                    "/tr", url, "/td", "SHA256", str(path)], check=True)
    verify(path, args)


def verify(path, args):
    subprocess.run([args.signtool, "verify", "/pa", "/all", "/tw", str(path)], check=True)
