#!/usr/bin/env python3
"""Read-only iPhone/iPad archive signing check before automatic Xcode export."""
import argparse
import datetime
import pathlib
import plistlib
import subprocess
import sys

TEAM = 'JVSN9NMGVQ'
APP_ID = 'oyna.abugeek.ios'
WIDGET_ID = APP_ID + '.widgets'


def inspect(bundle, expected):
    with (bundle / 'Info.plist').open('rb') as source:
        info = plistlib.load(source)
    if info.get('CFBundleIdentifier') != expected:
        raise ValueError(f'Unexpected bundle identifier for {bundle.name}')
    subprocess.run(['/usr/bin/codesign','--verify','--deep','--strict',str(bundle)],capture_output=True,check=True)
    details = subprocess.run(['/usr/bin/codesign','-dv','--verbose=4',str(bundle)],capture_output=True,text=True,check=True)
    lines = (details.stdout + details.stderr).splitlines()
    if f'TeamIdentifier={TEAM}' not in lines:
        raise ValueError(f'Signing team mismatch for {bundle.name}')
    ent = subprocess.run(['/usr/bin/codesign','-d','--entitlements',':-',str(bundle)],capture_output=True,check=True)
    entitlements = plistlib.loads(ent.stdout)
    if entitlements.get('com.apple.developer.team-identifier') != TEAM:
        raise ValueError(f'Entitlement team mismatch for {bundle.name}')
    if entitlements.get('application-identifier') != f'{TEAM}.{expected}':
        raise ValueError(f'Application entitlement identifier mismatch for {bundle.name}')
    profile_path = bundle / 'embedded.mobileprovision'
    if not profile_path.is_file():
        raise ValueError(f'Missing embedded provisioning profile for {bundle.name}')
    decoded = subprocess.run(['/usr/bin/security','cms','-D','-i',str(profile_path)],capture_output=True,check=True)
    profile = plistlib.loads(decoded.stdout)
    if TEAM not in profile.get('TeamIdentifier',[]):
        raise ValueError(f'Provisioning profile team mismatch for {bundle.name}')
    if profile.get('Entitlements',{}).get('application-identifier') != f'{TEAM}.{expected}':
        raise ValueError(f'Provisioning profile application mismatch for {bundle.name}')
    expiry = profile.get('ExpirationDate')
    if not isinstance(expiry, datetime.datetime) or expiry.replace(tzinfo=datetime.timezone.utc) <= datetime.datetime.now(datetime.timezone.utc):
        raise ValueError(f'Provisioning profile is expired or invalid for {bundle.name}')
    return info


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=pathlib.Path)
    args = parser.parse_args()
    try:
        apps = list((args.archive / 'Products/Applications').glob('*.app'))
        if len(apps) != 1: raise ValueError('Expected exactly one archived app')
        app = apps[0]
        info = inspect(app, APP_ID)
        if sorted(info.get('UIDeviceFamily',[])) != [1,2]: raise ValueError('iPhone/iPad family mismatch')
        extensions = list((app / 'PlugIns').glob('*.appex'))
        if len(extensions) != 1: raise ValueError('Expected exactly one widget extension')
        ext = inspect(extensions[0], WIDGET_ID)
        for key in ('CFBundleShortVersionString','CFBundleVersion'):
            if not info.get(key) or info[key]!=ext.get(key): raise ValueError('App/widget build version mismatch')
        print(f'iPhone/iPad archive signing preflight passed: {info["CFBundleShortVersionString"]} ({info["CFBundleVersion"]}), app and widget, intended team.')
        print('Run Apple automatic export validation separately; this does not upload.')
    except (ValueError, OSError, KeyError, plistlib.InvalidFileException, subprocess.CalledProcessError) as error:
        parser.exit(1, f'Archive signing preflight failed: {error}\n')


if __name__ == '__main__':
    main()
