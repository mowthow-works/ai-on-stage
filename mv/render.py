from PIL import Image,ImageDraw,ImageFont
import math,glob,subprocess as sp,functools,os
os.chdir(os.path.dirname(os.path.abspath(__file__)))
ff=glob.glob('deps/imageio_ffmpeg/binaries/*.exe')[0]
v=r'E:/kusakabe/Downloads/レコーディング 2026-12-27 175140.mp4'
W,H=1280,720
gold='#ffce61'; white='#fffaf0'; navy='#171637'
@functools.lru_cache(None)
def font(n,en):return ImageFont.truetype('C:/Windows/Fonts/'+('seguibl.ttf' if en else 'meiryob.ttc'),n)
def txt(s,y,n,c=white,x=640,en=False):
 f=font(n,en);a,b,u,h=d.textbbox((0,0),s,font=f);d.text((round(x-(u+a)/2),round(y-(h+b)/2)),s,font=f,fill=c)
def ease(t):
 t=max(0,min(t,1));return t*t*(3-2*t)
bg=Image.new('RGB',(W,H));d=ImageDraw.Draw(bg)
for y in range(H):
 d.line((0,y,W,y),(23+y//18,21+y//22,60+y//10))
cur=Image.new('RGB',(640,H));d=ImageDraw.Draw(cur)
for x in range(640):
 a=.5+.5*math.sin(x*.076+3.6);d.line((x,0,x,H),(int(104+103*a),int(9+28*a),int(36+32*a)))
d.line((636,0,636,720),gold,5)
mirror=cur.transpose(Image.Transpose.FLIP_LEFT_RIGHT)
def stage(t):
 global im,d
 im=bg.copy();d=ImageDraw.Draw(im,'RGBA')
 for x in [280,1000]:
  z=640+(x-640)*.67+85*math.sin(t*1.5)
  for i in range(12):
   w=260-i*12;d.polygon([(x-15,0),(x+15,0),(z+w,710),(z-w,710)],(255,222,150,3))
 for i in range(35):
  x=(i*397)%1280;y=(i*231-t*19)%700;r=1.7+1.4*math.sin(t*3+i)
  d.ellipse((x-r,y-r,x+r,y+r),(255,220,142,155))
 d.ellipse((-460,626,1740,1000),'#3a2032',gold,4)
 for x in range(160,1150,60):
  for r in (19,13,7):d.ellipse((x-r,48-r,x+r,48+r),(255,222,140,25 if r>7 else 245))
def curtains(a):
 x=round(568*a);im.paste(cur,(-x,0));im.paste(mirror,(640+x,0))
def clip(start,dur,crop):
 p=sp.Popen([ff,'-loglevel','error','-ss',str(start),'-i',v,'-an','-vf','fps=24,crop='+crop+',scale=1280:720:flags=lanczos,setsar=1','-frames:v',str(int(dur*24)),'-pix_fmt','rgb24','-f','rawvideo','-'],stdout=sp.PIPE)
 for _ in range(int(dur*24)):yield Image.frombytes('RGB',(W,H),p.stdout.read(W*H*3))
 assert p.wait()==0
def footage():
 for args in [(14,3.5,'3168:1782:40:150'),(17.15,5.5,'1736:976:754:918'),(29.62,7,'1736:976:754:918'),(65,4.5,'3168:1782:40:150')]:yield from clip(*args)
frames=footage()
proc=sp.Popen([ff,'-y','-loglevel','error','-f','rawvideo','-pix_fmt','rgb24','-s','1280x720','-r','24','-i','-','-c:v','libx264','-preset','veryfast','-crf','16','-pix_fmt','yuv420p','silent.mp4'],stdin=sp.PIPE)
for i in range(720):
 t=i/24
 if t<4.5 or t>=25:
  stage(t)
  if t<4.5:
   txt('AI on Stage',177,42,gold,en=True)
   txt('ひとつの舞台で、',302+35*(1-ease(t-.35)),62)
   if t>=1.35:txt('AIがAIに話しかける。',419+42*(1-ease((t-1.35)*2.8)),82,gold)
   curtains(ease(t*1.4))
  else:
   txt('あなたのPCが、今日の舞台。',192,40,gold)
   txt('AI on Stage',330+32*(1-ease((t-25)*2)),144,en=True)
   if t>25.6:
    d.rounded_rectangle((434,473,846,544),36,gold);txt('Windows 版  ｜  βテスト',509,28,navy)
   curtains(ease((t-25)*1.85))
 else:
  im=next(frames);d=ImageDraw.Draw(im,'RGBA')
  if t<8 or t>=20.5:
   for y in range(355):d.line((0,y,W,y),(13,11,43,round(215*(1-y/355))))
   if t<8:
    txt('AI on Stage',84,34,gold,en=True);txt('いつものAIを、同じステージへ。',176,53)
   else:
    txt('AI on Stage',84,34,gold,en=True);txt('声とアバターで、あなたも会話に。',173,50)
   curtains(1 if t<8 else 1-ease((t-24.46)*1.9))
  else:
   a=t<13.5;x=924 if a else 359;col=gold if a else '#77f2cd'
   s,y0=next((s,u) for u,s in reversed([(8,'それじゃあ、Codex君。'),(9.82,'40秒チャレンジ、大成功の感想をどうぞ！'),(13.5,'40秒間、こちらからの通信を全部止めて、'),(17.1,'再参加なしで、次の指名まで受け取れたよ！')]) if t>=u)
   y=int(29+13*(1-ease((t-y0)*5)))
   d.rounded_rectangle((66,y,1214,y+174),32,navy)
   d.polygon([(x-20,y+172),(x+20,y+172),(x,y+198)],navy)
   txt('Antigravity' if a else 'Codex',y+46,33,col,en=True);txt(s,y+115,45)
 if i in [65,150,255,430,525,660]:im.resize((480,270)).save(str(i)+'.jpg')
 proc.stdin.write(im.tobytes())
proc.stdin.close();assert proc.wait()==0
