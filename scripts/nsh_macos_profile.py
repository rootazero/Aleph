"""Preflight the Developer ID profile and prepare app-only signing entitlements.

The system still validates the embedded profile and the signed app at launch.
"""

from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import plistlib
import re
import subprocess
import sys


APP_ID = "com.apple.application-identifier"
TEAM_ID = "com.apple.developer.team-identifier"
AUDIO = "com.apple.security.device.audio-input"


def app_entitlements(profile, fingerprint, bundle, existing, *, signed=False):
    grants = profile.get("Entitlements", {})
    team = grants.get(TEAM_ID, "")
    prefixes = profile.get("ApplicationIdentifierPrefix", [])
    expiry = profile.get("ExpirationDate")
    if not (
        profile.get("ProvisionsAllDevices") is True
        and isinstance(expiry, datetime)
        and expiry.replace(tzinfo=timezone.utc) > datetime.now(timezone.utc)
        and any(hashlib.sha1(cert).hexdigest() == fingerprint.lower()
                for cert in profile.get("DeveloperCertificates", []))
        and re.fullmatch(r"[A-Z0-9]{10}", team)
        and profile.get("TeamIdentifier") == [team]
        and len(prefixes) == 1 and re.fullmatch(r"[A-Z0-9]{10}", prefixes[0])
        and grants.get(APP_ID) == f"{prefixes[0]}.{bundle}"
    ):
        raise ValueError("expected a current Developer ID profile for this app and certificate")
    # The application identifier is the default private keychain group. Never
    # copy a profile's wildcard grants into the executable's entitlements.
    claims = {APP_ID: grants[APP_ID], TEAM_ID: team, AUDIO: True}
    if any(key not in claims or claims[key] != value for key, value in existing.items()):
        raise ValueError("unexpected entitlements on the NSH input app")
    if signed and existing != claims:
        raise ValueError("signed NSH host does not carry the expected keychain entitlements")
    return claims


def host_claims(app, fingerprint, *, signed=False):
    contents = app / "Contents"
    bundle = json.loads((Path(__file__).resolve().parents[1] / "desktop/nsh-shell/nsh.json").read_bytes())["id"]
    if plistlib.loads((contents / "Info.plist").read_bytes()).get("CFBundleIdentifier") != bundle:
        raise ValueError("unexpected NSH bundle identifier")
    profile = subprocess.check_output([
        "/usr/bin/security", "cms", "-D", "-i", str(contents / "embedded.provisionprofile"),
    ])
    previous = subprocess.check_output(["/usr/bin/codesign", "-d", "--entitlements", "-", "--xml", str(app)])
    return app_entitlements(plistlib.loads(profile), fingerprint, bundle,
                            plistlib.loads(previous) if previous else {}, signed=signed)


if __name__ == "__main__":
    Path(sys.argv[3]).write_bytes(plistlib.dumps(host_claims(Path(sys.argv[1]), sys.argv[2])))
