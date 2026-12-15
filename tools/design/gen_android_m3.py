#!/usr/bin/env python3
"""Writes the Android Material 3 colour scheme from the Firuza seed.

Usage: python3 tools/design/gen_android_m3.py android-client/app/src/main/res
Needs the materialyoucolor package (python3 -m pip install materialyoucolor).
"""
import re,sys
from materialyoucolor.hct import Hct
from materialyoucolor.scheme.scheme_tonal_spot import SchemeTonalSpot
from materialyoucolor.dynamiccolor.material_dynamic_colors import MaterialDynamicColors as M
res=sys.argv[1]
names=["primary","onPrimary","primaryContainer","onPrimaryContainer","secondary","onSecondary","secondaryContainer","onSecondaryContainer","tertiary","onTertiary","tertiaryContainer","onTertiaryContainer","error","onError","errorContainer","onErrorContainer","background","onBackground","surface","onSurface","surfaceVariant","onSurfaceVariant","outline","outlineVariant","inverseSurface","inverseOnSurface","inversePrimary","surfaceDim","surfaceBright","surfaceContainerLowest","surfaceContainerLow","surfaceContainer","surfaceContainerHigh","surfaceContainerHighest"]
snake=lambda n: re.sub(r'([A-Z])',lambda m:'_'+m.group(1).lower(),n)
# Brand pins: Firuza itself is the primary in light, Firuza light in dark.
pins={False:{"primary":"#0E7872"},True:{"primary":"#55C6BE"}}
for dark,folder in ((False,"values"),(True,"values-night")):
    s=SchemeTonalSpot(Hct.from_int(0xFF0E7872),dark,0.0,spec_version="2021")
    lines=['<?xml version="1.0" encoding="utf-8"?>',
     '<!-- Generated: Material 3 tonal-spot scheme (spec 2021) from the Firuza seed #0E7872,',
     '     tools/design/gen_android_m3.py. Primary is pinned to the brand Firuza. Do not edit by hand. -->',
     '<resources>']
    for n in names:
        v=pins[dark].get(n,"#%06X"%(getattr(M,n).get_argb(s)&0xFFFFFF))
        lines.append(f' <color name="m3_{snake(n)}">{v}</color>')
    lines.append('</resources>')
    open(f"{res}/{folder}/colors_m3.xml","w").write("\n".join(lines)+"\n")
print("written")
