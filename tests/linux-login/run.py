"""Docker side. Each phase gets a fresh snapshot. No TCP listeners."""
import base64
import io
import json
from pathlib import Path
import socket
import subprocess as sp
import sys
import time

from PIL import Image, ImageChops, ImageStat


def connect(name,vm):
    sock=socket.socket(socket.AF_UNIX)
    sock.settimeout(420)
    for _ in range(200):
        if vm.poll() is not None:
            raise RuntimeError(f'QEMU exited {vm.returncode}')
        try:
            sock.connect(name)
            return sock
        except (FileNotFoundError,ConnectionRefusedError):
            time.sleep(.05)
    raise TimeoutError(name)


def qmp(stream, op, **args):
    stream.write(json.dumps(dict(execute=op,arguments=args)).encode()+b'\n')
    while True:
        reply=json.loads(stream.readline())
        if 'error' in reply:
            raise RuntimeError(reply)
        if 'return' in reply:
            return reply['return']


def display(stream,event):
    if 'key' in event:
        assert event['key'] in ('caps_lock', 'ret')
        qmp(stream,'send-key',keys=[dict(type='qcode',data=event['key'])])
    elif 'frame' in event:
        path = dest / (phase+'.png')
        qmp(stream,'screendump',filename=str(path),format='png',device='gpu',head=0)
        ref = Image.open(path).convert('RGB')
        got = Image.open(io.BytesIO(base64.b64decode(event['frame'],validate=True))).convert('RGB')
        got.save(dest / (phase+'-viewer.png'))
        if ref.size != got.size or max(ImageStat.Stat(got).stddev) < 3:
            raise RuntimeError('empty picture or wrong monitor')
        error = sum(ImageStat.Stat(ImageChops.difference(ref,got)).mean)/3
        if error > 6:
            raise RuntimeError(f'picture error {error}')
        print(f'PASS {disk} {phase} picture {got.size}, mean error {error:.2f}')


def events(stream,link):
    for line in link:
        event = json.loads(line)
        if 'key' in event or 'frame' in event:
            try:
                display(stream,event)
            except Exception as e:
                if disk!='fedora':
                    raise
                # Let the guest finish its audit even if the picture was wrong.
                print('FAIL',e)
                link.write(b'-')
            else:
                link.write(b'+')
            link.flush()
        elif 'text' in event:
            with (dest/'guest.log').open('a') as log:
                print(event['text'],file=log)
        elif 'row' in event:
            print(event['row'], *event['data'].values())
        elif event.get('done') == 'ok':
            return
        else:
            qmp(stream,'screendump',filename=str(dest/(phase+'-failed.png')),format='png',device='gpu',head=0)
            raise RuntimeError(event)
    raise RuntimeError('guest report ended early')


def launch():
    display='dbus,gl=off' if heads==2 else 'none'
    kernel=f'root=/dev/vda rw console=ttyS0 systemd.unit=multi-user.target signin={disk},{phase},{count}'
    if disk=='fedora':
        kernel+=' selinux=1 enforcing=1 audit=1 audit_backlog_limit=8192'
    command=['qemu-system-x86_64','-accel','kvm','-smp','4','-m','5120','-cpu','host',
        '-nic','none','-vga','none','-display',display,'-no-reboot','-monitor','none',
        '-serial',f'file:{dest}/{phase}-console.txt','-device','virtio-rng-pci',
        '-device',f'virtio-gpu-pci,id=gpu,max_outputs={heads},xres=1280,yres=800',
        '-kernel',f'{base}/kernel','-initrd',f'{base}/initrd','-append',kernel,
        '-drive',f'file={base}/base.raw,format=raw,if=virtio,snapshot=on',
        '-qmp',f'unix:/tmp/{phase}.qmp,server=on,wait=off',
        '-device','virtio-serial-pci','-chardev',f'socket,id=data,path=/tmp/{phase}.data,server=on,wait=off',
        '-device','virtserialport,chardev=data,name=signin','-S']

    with sp.Popen(command) as vm:
        try:
            with connect(f'/tmp/{phase}.qmp',vm) as q, connect(f'/tmp/{phase}.data',vm) as s:
                with q.makefile('rwb',buffering=0) as stream,s.makefile('rwb') as link:
                    stream.readline()
                    qmp(stream,'qmp_capabilities')
                    if heads==2:
                        for i,w in enumerate([1280,1024]):
                            sp.run(['busctl','--user','call','org.qemu',f'/org/qemu/Display1/Console_{i}',
                                    'org.qemu.Display1.Console','SetUIInfo','qqiiuu','310','200',
                                    str(i*1280),'0',str(w),'800'],check=True)
                    qmp(stream,'cont')
                    events(stream,link)
                    qmp(stream,'quit')
                    if vm.wait(timeout=10):
                        raise RuntimeError('abnormal QEMU exit')
        finally:
            if vm.poll() is None:
                vm.terminate()


if __name__=='__main__':
    disk=sys.argv[1]
    dest=Path(sys.argv[2])
    base=Path('/disks/fedora' if disk=='fedora' else '/disks')
    if not (base/'ready').exists():
        sys.exit('Run ./run.sh first')
    count = int(sys.argv[3])
    for phase in ('single','german','french','double','stress'):
        heads = 2 if phase == 'double' else 1
        launch()
