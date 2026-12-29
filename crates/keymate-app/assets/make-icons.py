import sys, json
from fontTools.ttLib import TTFont
from fontTools import subset
src, info, out = sys.argv[1:4]
d = json.load(open(info))
# Segoe Fluent code point -> Lucide icon name
m = {0xE80F:'house',0xE716:'users',0xE765:'keyboard',0xE962:'mouse',0xE7F4:'monitor',0xE71D:'layout-grid',
     0xEDC6:'pen-line',0xE9D9:'activity',0xE713:'settings',0xE73E:'check',0xE7BA:'triangle-alert',0xE946:'info',
     0xE721:'search',0xE74D:'trash-2',0xEA18:'shield',0xE815:'hand',0xE7F8:'usb'}
f = TTFont(src)
cmap = f.getBestCmap()
glyphs = {}
for cp, name in m.items():
    lc = int(d[name]['encodedCode'].strip('\\'), 16)
    glyphs[cp] = cmap[lc]
opts = subset.Options(); opts.glyph_names = True; opts.notdef_outline = True; opts.name_IDs=['*']; opts.layout_features=[]
s = subset.Subsetter(opts); s.populate(glyphs=list(glyphs.values())); s.subset(f)
for t in f['cmap'].tables:
    t.cmap = {cp: g for cp, g in glyphs.items()}
f['cmap'].tables = [t for t in f['cmap'].tables if t.isUnicode()]
f.save(out)
print('glyf' in f, {hex(k):v for k,v in glyphs.items()})
