import sys, math
from PIL import Image, ImageDraw, ImageFilter, ImageChops
S=2048; k=S/512
def lerp(a,b,t): return tuple(int(a[i]+(b[i]-a[i])*t) for i in range(3))
stops=[(0,(124,92,255)),(0.55,(79,123,255)),(1,(34,211,238))]
def grad(t):
    for (t0,c0),(t1,c1) in zip(stops,stops[1:]):
        if t<=t1: return lerp(c0,c1,(t-t0)/(t1-t0))
    return stops[-1][1]
# diagonal gradient via small image resized
g=Image.new('RGB',(256,256))
px=g.load()
for y in range(256):
    for x in range(256):
        px[x,y]=grad((x+y)/510)
bg=g.resize((S,S),Image.BICUBIC).convert('RGBA')
# shine
sh=Image.new('L',(S,S),0); d=ImageDraw.Draw(sh)
cx,cy,r=0.28*S,0.18*S,0.75*S
for i in range(60,0,-1):
    rr=r*i/60; a=int(0.38*255*(1-i/60))
    d.ellipse([cx-rr,cy-rr,cx+rr,cy+rr],fill=a)
white=Image.new('RGBA',(S,S),(255,255,255,255))
bg=Image.composite(white,bg,sh) if False else Image.alpha_composite(bg,Image.merge('RGBA',(*white.split()[:3],sh)))
mask=Image.new('L',(S,S),0); ImageDraw.Draw(mask).rounded_rectangle([16*k,16*k,496*k,496*k],radius=120*k,fill=255)
out=Image.new('RGBA',(S,S),(0,0,0,0)); out.paste(bg,(0,0),mask)
lay=Image.new('RGBA',(S,S),(0,0,0,0)); d=ImageDraw.Draw(lay)
def bez(p0,p1,p2,p3,n=80):
    return [tuple((1-t)**3*p0[i]+3*(1-t)**2*t*p1[i]+3*(1-t)*t**2*p2[i]+t**3*p3[i] for i in range(2)) for t in [j/n for j in range(n+1)]]
def stroke(pts,w,col):
    pts=[(x*k,y*k) for x,y in pts]; w=w*k
    d.line(pts,fill=col,width=int(w),joint='curve')
    for p in (pts[0],pts[-1]): d.ellipse([p[0]-w/2,p[1]-w/2,p[0]+w/2,p[1]+w/2],fill=col)
def trailmask(pts,w,op):
    m=Image.new('L',(S,S),0); dd=ImageDraw.Draw(m)
    q=[(x*k,y*k) for x,y in pts]; ww=w*k
    for i in range(len(q)):
        x,y=q[i]; dd.ellipse([x-ww/2,y-ww/2,x+ww/2,y+ww/2],fill=255)
    return m.point(lambda v:int(v*op))
for pts,w,op in [(bez((84,404),(150,404),(196,372),(226,318),300),22,0.55),(bez((60,336),(96,338),(124,326),(146,306),300),16,0.32)]:
    m=trailmask(pts,w,op)
    out=Image.alpha_composite(out,Image.merge('RGBA',(*white.split()[:3],ImageChops.multiply(m,out.split()[3]))))
pl=Image.new('RGBA',(S,S),(0,0,0,0)); d=ImageDraw.Draw(pl)
P=lambda *a:[(x*k,y*k) for x,y in a]
# soft shadow under plane
shd=Image.new('RGBA',(S,S),(0,0,0,0)); ds=ImageDraw.Draw(shd)
ds.polygon(P((418,124),(126,258),(244,292),(278,416)),fill=(30,20,90,90)); shd=shd.filter(ImageFilter.GaussianBlur(14*k))
out=Image.alpha_composite(out,shd)
d.polygon(P((410,112),(118,246),(236,280)),fill=(255,255,255,255))
d.polygon(P((410,112),(236,280),(270,404)),fill=(228,234,255,255))
d.polygon(P((236,280),(270,404),(214,330)),fill=(185,198,255,255))
out=Image.alpha_composite(out,pl)
dst=sys.argv[1]
for n in [1024,512,256,128,64,48,32,16]:
    out.resize((n,n),Image.LANCZOS).save(f"{dst}/icon-{n}.png")
out.resize((256,256),Image.LANCZOS).save(f"{dst}/glide.ico",sizes=[(16,16),(32,32),(48,48),(64,64),(128,128),(256,256)])
