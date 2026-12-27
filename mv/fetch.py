import urllib.request as u,json,zipfile,hashlib,io
for n in ['imageio-ffmpeg/0.6.0','pillow/11.3.0']:
 f=next(x for x in json.load(u.urlopen('https://pypi.org/pypi/'+n+'/json'))['urls'] if x['filename'].endswith('win_amd64.whl') and ('cp312-cp312-' in x['filename'] or 'py3-' in x['filename']))
 b=u.urlopen(f['url']).read()
 assert hashlib.sha256(b).hexdigest()==f['digests']['sha256']
 zipfile.ZipFile(io.BytesIO(b)).extractall('deps')
