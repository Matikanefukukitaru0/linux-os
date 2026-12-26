"""Small things that programs from elsewhere look for in a system.

    python3 -I tools/system-data.py ROOT GCONV CERTDATA ZONES

- /etc/ssl/certs/ca-certificates.crt: whom to believe on the web, from the list
  that Mozilla keeps for Firefox (it comes with NSS)
- /usr/share/zoneinfo: the time zones that Candor knows
- /usr/lib64/gconv/gconv-modules: which text encodings there are
"""
import base64, datetime, os, re, struct, sys

root, gconv, certdata, zones = sys.argv[1:]


def write(path, data):
    path = os.path.join(root, path)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)


def objects(text):
    """The entries of certdata.txt as dictionaries."""
    lines, one = iter(text.splitlines()), {}
    for l in lines:
        if not l.startswith("CKA_"):
            continue
        name, kind, *value = l.split(None, 2)
        if name == "CKA_CLASS" and one:
            yield one
            one = {}
        if kind == "MULTILINE_OCTAL":
            octal = ""
            for l in lines:
                if l == "END":
                    break
                octal += l
            one[name] = bytes(int(o, 8) for o in octal.split("\\")[1:])
        else:
            one[name] = value[0] if value else ""
    yield one


def certificates():
    all_ = list(objects(open(certdata, encoding="utf-8").read()))
    trusted = {(o["CKA_ISSUER"], o["CKA_SERIAL_NUMBER"]) for o in all_ if o.get("CKA_TRUST_SERVER_AUTH") == "CKT_NSS_TRUSTED_DELEGATOR"}
    # when the build is dated, so that it always gives the same
    today = datetime.datetime.fromtimestamp(int(os.environ.get("SOURCE_DATE_EPOCH", "1766600000")), datetime.timezone.utc).strftime("%y%m%d%H%M%SZ").encode()
    out, n = ["# From Mozilla's list, as it comes with NSS (MPL 2.0)\n"], 0
    for o in all_:
        if o["CKA_CLASS"] != "CKO_CERTIFICATE" or (o["CKA_ISSUER"], o["CKA_SERIAL_NUMBER"]) not in trusted:
            continue
        # Mozilla does not believe newer ones by these any more
        until = o.get("CKA_NSS_SERVER_DISTRUST_AFTER")
        if isinstance(until, bytes) and until < today:
            continue
        b = base64.b64encode(o["CKA_VALUE"]).decode()
        name = o["CKA_LABEL"].strip('"')
        out.append(f"\n# {name}\n-----BEGIN CERTIFICATE-----\n" + "".join(b[i : i + 64] + "\n" for i in range(0, len(b), 64)) + "-----END CERTIFICATE-----\n")
        n += 1
    assert n > 80, f"only {n} certificates"
    write("etc/ssl/certs/ca-certificates.crt", "".join(out).encode())
    # where OpenSSL, and programs made on Fedora, look
    os.symlink("certs/ca-certificates.crt", os.path.join(root, "etc/ssl/cert.pem"))
    os.makedirs(os.path.join(root, "etc/pki/tls/certs"))
    os.symlink("/etc/ssl/certs/ca-certificates.crt", os.path.join(root, "etc/pki/tls/certs/ca-bundle.crt"))
    return n


def zone(rule):
    """A time zone file (RFC 9636) that says: always by this rule."""
    m = re.match(r"(<[^>]+>|[A-Za-z]+)([-+]?)(\d+)(?::(\d+))?", rule)
    name = m[1].strip("<>").encode() + b"\0"
    # the rule counts what to add to get to UTC, the file the other way round
    offset = (int(m[3]) * 60 + int(m[4] or 0)) * 60 * (1 if m[2] == "-" else -1)
    kind = struct.pack(">lbB", offset, 0, 0)
    head = lambda times: b"TZif2" + bytes(15) + struct.pack(">6l", 0, 0, 0, times, 1, len(name))
    # the rule only counts after the last change in the list, so there is one
    return head(0) + kind + name + head(1) + struct.pack(">q", -(1 << 31)) + b"\0" + kind + name + b"\n" + rule.encode() + b"\n"


def timezones():
    n = 0
    for l in open(zones, encoding="utf-8"):
        name, rule = l.rstrip("\n").split("\t")
        write(f"usr/share/zoneinfo/{name}", zone(rule))
        n += 1
    write("usr/share/zoneinfo/UTC", zone("UTC0"))
    return n


def encodings():
    ours, out = os.path.join(root, "usr/lib64/gconv"), []
    lists = [os.path.join(gconv, "gconv-modules")] + sorted(os.path.join(gconv, "gconv-modules.d", f) for f in os.listdir(os.path.join(gconv, "gconv-modules.d")))
    lines = [l.split() for f in lists for l in open(f) if l.startswith(("alias", "module"))]
    lines = [l for l in lines if l[0] == "alias" or os.path.exists(os.path.join(ours, l[3] + ".so"))]
    names = {x for l in lines if l[0] == "module" for x in l[1:3]}
    lines = [l for l in lines if l[0] == "module" or l[2] in names]
    write("usr/lib64/gconv/gconv-modules", "".join("\t".join(l) + "\n" for l in lines).encode())
    return len(names)


print(certificates(), "certificates,", timezones(), "time zones,", encodings(), "encodings")
