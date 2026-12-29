#!/usr/bin/env python3
"""Resolve a valid local Apple code-signing identity for an explicit team/type.

Reads public certificate metadata and Keychain's valid-identity listing only.
Never exports, creates, revokes or imports private keys/certificates.
"""
import argparse
import base64
import hashlib
import re
import subprocess
import sys

TEAM = 'JVSN9NMGVQ'
KINDS = {'development': 'Apple Development', 'distribution': 'Apple Distribution', 'developer-id': 'Developer ID Application'}


def resolve(candidates, team, kind, requested=None):
    prefix = KINDS[kind] + ':'
    eligible = {fp: label for fp, label, org in candidates if label.startswith(prefix) and org == team}
    if requested:
        eligible = {fp: label for fp, label in eligible.items() if fp == requested.upper() or label == requested}
    if len(eligible) != 1:
        raise ValueError(f'Expected exactly one valid {KINDS[kind]} identity for team {team}; found {len(eligible)}. Choose a matching identity explicitly in Keychain/Xcode; never use another team.')
    return next(iter(eligible))


def local_candidates(kind):
    identities = subprocess.run(['/usr/bin/security','find-identity','-v','-p','codesigning'],capture_output=True,text=True,check=True).stdout
    labels = dict(re.findall(r'\b([0-9A-F]{40})\s+"([^"\n]+)"', identities))
    public = subprocess.run(['/usr/bin/security','find-certificate','-a','-c',KINDS[kind],'-p'],capture_output=True)
    for cert in re.findall(rb'-----BEGIN CERTIFICATE-----.*?-----END CERTIFICATE-----', public.stdout, re.S):
        der = base64.b64decode(b''.join(cert.splitlines()[1:-1]))
        fp = hashlib.sha1(der).hexdigest().upper() # codesign's identity selector is the certificate fingerprint
        if fp not in labels:
            continue
        subject = subprocess.run(['/usr/bin/openssl','x509','-noout','-subject','-nameopt','RFC2253'],input=cert,capture_output=True,check=True).stdout.decode().strip()
        org = re.search(r'(?:^|[,=])OU=([A-Z0-9]{10})(?:,|$)', subject)
        if org:
            yield fp, labels[fp], org.group(1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--kind', choices=KINDS, required=True)
    parser.add_argument('--team', default=TEAM)
    parser.add_argument('--identity', help='Exact Keychain identity name or certificate fingerprint (optional)')
    args = parser.parse_args()
    if not re.fullmatch(r'[A-Z0-9]{10}', args.team):
        parser.error('Invalid Apple team identifier')
    try:
        fp = resolve(local_candidates(args.kind), args.team, args.kind, args.identity)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.exit(1, f'Signing preflight: {error}\n')
    print(fp)


if __name__ == '__main__':
    main()
