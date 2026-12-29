"""Only in the isolated test guest. The display and test account are disposable."""
import io
from PIL import Image
import base64
import json
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import subprocess as sp
import time
import traceback

now, sleep = time.monotonic, time.sleep
count = Path('/home/tester/.count')
port = Path('/dev/virtio-ports/signin')
for _ in range(300):
    if port.exists():
        break
    sleep(.1)
link = port.open('r+b', buffering=0)


def send(**event):
    data = memoryview(json.dumps(event).encode() + b'\n')
    while data:
        data = data[link.write(data):]


def log(*args):
    send(text=' '.join(map(str, args)))


def row(test, **data):
    send(row=test, data=data)


def cmd(*args, **opts):
    p = sp.run(args, capture_output=True, text=True, timeout=45, **opts)
    if p.returncode:
        log(p.stdout,p.stderr)
        p.check_returncode()
    return p.stdout.strip()


def write(path, text):
    p = Path(path)
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(text)


def seat():
    sid = cmd('loginctl', 'show-seat', 'seat0', '-p', 'ActiveSession', '--value')
    if not sid:
        return {}
    p = sp.run(['loginctl', 'show-session', sid], capture_output=True, text=True, timeout=5)
    if p.returncode:  # A session can disappear between the two queries.
        return {}
    return dict(line.split('=', 1) for line in p.stdout.splitlines() if '=' in line)


def wait_for(cls, timeout=55):
    end = now()+timeout
    while now()<end:
        s = seat()
        if s.get('Class') == cls and s.get('Active') == 'yes' and s.get('Seat') == 'seat0':
            if cls=='user' and s['Name']!='tester':
                raise RuntimeError('unexpected user')
            log('seat0', cls, s['Id'], s['Name'], s['Type'], s.get('Desktop',''))
            return s
        sleep(.25)
    raise RuntimeError(f'no {cls} on seat0: {s}')


def ready():
    s = wait_for('greeter')
    if disk=='gdm':
        # The session is there long before the screen: 9 s on a busy computer.
        end = now()+40
        while 'Entering running state' not in cmd('journalctl','-b','_UID='+s['User'],'--no-pager','-o','cat',
                                                  '--since','@'+str(int(int(s['TimestampMonotonic'])/1e6+time.time()-now()))):
            if now()>end:
                raise RuntimeError('GNOME never drew its sign-in screen')
            sleep(.25)
    sleep(3)
    if s['Type']!=('x11' if disk=='lightdm' else 'wayland'):
        raise RuntimeError('unexpected greeter backend: '+s['Type'])
    return s


def setup(layout):
    log('Configuring', dm, layout)
    cmd('modprobe','uinput')
    cmd('modprobe','virtio_gpu')
    cmd('udevadm','settle')
    # Keep exactly one session choice so the login lands in the requested desktop.
    wanted = dict(gdm='wayland-sessions/gnome', lightdm='xsessions/xfce',
                  sddm='wayland-sessions/plasma')[disk]
    keep = Path('/usr/share/'+wanted+'.desktop')
    if not keep.is_file():
        raise FileNotFoundError(keep)
    for folder in ['wayland-sessions','xsessions']:
        for path in Path('/usr/share',folder).glob('*.desktop'):
            if path!=keep:
                path.rename(path.with_suffix('.off'))
    defaults = '/etc/dconf/db/gdm.d/00-test' if fedora else '/etc/gdm3/greeter.dconf-defaults'
    write(defaults, f"""[org/gnome/login-screen]
disable-user-list=true
[org/gnome/desktop/input-sources]
sources=[('xkb', '{layout}')]
[org/gnome/desktop/session]
idle-delay=uint32 30
[org/gnome/settings-daemon/plugins/power]
sleep-inactive-ac-type='nothing'
""")
    if fedora:
        cmd('dconf','update')
        cmd('localectl','--no-convert','set-keymap',layout)
        cmd('localectl','--no-convert','set-x11-keymap',layout,'pc105')
        for file in ('/etc/gdm/custom.conf',defaults,'/etc/vconsole.conf','/etc/X11/xorg.conf.d/00-keyboard.conf'):
            log(file,Path(file).read_text())
    else:
        debian(layout)
    cmd('systemctl','stop','systemd-localed')
    status = cmd('localectl','status')
    if not re.search(r'X11 Layout: '+layout+'$',status,re.M):
        raise RuntimeError(status)
    log(status)
    unit = Path('/etc/systemd/system/display-manager.service')
    unit.unlink(missing_ok=True)
    unit.symlink_to(cmd('systemctl','show',dm+'.service','--property=FragmentPath','--value'))
    cmd('systemctl','daemon-reload')


def debian(layout):
    write('/etc/X11/default-display-manager', shutil.which(dm)+'\n')
    write('/etc/lightdm/lightdm.conf.d/99-test.conf', """[Seat:*]
greeter-session=lightdm-gtk-greeter
greeter-hide-users=true
greeter-show-manual-login=true
user-session=xfce
xserver-command=Xorg -s 1
""")
    write('/etc/sddm.conf', """[General]
DisplayServer=wayland
GreeterEnvironment=QT_WAYLAND_SHELL_INTEGRATION=layer-shell
[Wayland]
CompositorCommand=kwin_wayland --drm --no-lockscreen --no-global-shortcuts --locale1
[Theme]
Current=breeze
""")
    write('/var/lib/sddm/state.conf','[Last]\nUser=tester\nSession=plasma.desktop\n')
    cmd('chown','sddm:sddm','/var/lib/sddm/state.conf')
    write('/etc/default/keyboard',f'XKBMODEL="pc105"\nXKBLAYOUT="{layout}"\nXKBVARIANT=""\nXKBOPTIONS=""\n')
    log(Path('/etc/default/keyboard').read_text())
    log('Greeter configuration', Path(dict(gdm='/etc/gdm3/greeter.dconf-defaults',
        sddm='/etc/sddm.conf', lightdm='/etc/lightdm/lightdm.conf.d/99-test.conf')[disk]).read_text())


def rejected(since):
    sleep(5)
    if seat().get('Class')!='greeter':
        raise RuntimeError('wrong password left greeter')
    journal=cmd('journalctl','-b','--no-pager','--since',since,'-o','cat')
    failures=[line for line in journal.splitlines() if 'authentication failure' in line.lower()
              and 'pam_unix(' in line and 'tester' in line]
    if fedora and not failures:
        failures=[line for line in journal.splitlines() if 'tester' in line and 'pam_' in line
                  and re.search(r'gdm-.*:auth\).*authentication (?:failed|failure)',line,re.I)]
    if not failures:
        raise RuntimeError('no PAM refusal for tester')
    log(failures[-1])


def logout():
    s=wait_for('user')
    log('sign out',s['Id'])
    if disk=='sddm':
        # Terminating Plasma from outside can leave SDDM without a greeter.
        # Exercise Plasma's own Log Out. Never restart SDDM to pass this check.
        cmd('setpriv','--reuid=tester','--regid=tester','--init-groups',
            'env',f'XDG_RUNTIME_DIR=/run/user/{uid}','busctl','--user','call',
            'org.kde.Shutdown','/Shutdown','org.kde.Shutdown','logout')
    else:
        cmd('loginctl','terminate-session',s['Id'])
    ready()
    wait_port(True)
    # GNOME and Plasma don't start for a person whose last session still ends
    # (systemd: TransactionIsDestructive). That says nothing about signing in.
    # systemd ends a Plasma program that doesn't quit by itself after 90 s.
    end=now()+120
    while sp.run(['systemctl','show',f'user@{uid}','-p','ActiveState','--value'],
                 capture_output=True,text=True).stdout.strip()!='inactive':
        if now()>end:
            raise RuntimeError('the last session did not end')
        sleep(.1)


def observe():
    end=now()+45
    while now()<end:
        if count.exists():
            hits,started,focused,first,active,heartbeat=map(int,count.read_text().split())
            if active and focused and heartbeat-focused>=1500000 and 0<=now()-heartbeat/1e6<.6:
                return dict(hits=hits, start_ms=started//1000, focus_ms=focused//1000,
                            first_ms=first//1000, active=active)
        sleep(.2)
    raise RuntimeError('no fresh focused desktop counter: '+(count.read_text().strip() if count.exists() else 'none'))


helper = '/usr/libexec/laminar/laminar-login'
saved = '/root/device'
viewer = ['newcomer','login','127.0.0.1',saved]


def check(ok, name):
    if not ok:
        raise RuntimeError(name)
    row('PASS '+name)


def wait_port(expected, seconds=8):
    end = now()+seconds
    while now()<end:
        with socket.socket() as s:
            s.settimeout(.3)
            if (s.connect_ex(('127.0.0.1',8795)) == 0) == expected:
                return
        sleep(.2)
    raise RuntimeError('unexpected listener state')


def switch(value, who=None):
    cmd('env','SUDO_UID='+str(uid if who is None else who),helper,'allow',value)


def pair():
    # Pair through the ordinary X11 host on a private display before the greeter starts.
    user = ['setpriv','--reuid=tester','--regid=tester','--init-groups',
            'env','HOME=/home/tester','DISPLAY=:81','LAMINAR_NO_HARDWARE=1']
    switch('on')
    cmd('systemctl','start','systemd-user-sessions.service')
    cmd('systemd-run','--unit=test-x','--collect',*user,'/usr/bin/Xvfb',':81','-screen','0','1280x800x24','-nolisten','tcp')
    for _ in range(80):
        if Path('/tmp/.X11-unix/X81').exists():
            break
        sleep(.1)
    cmd('systemd-run','--unit=test-host','--collect',*user,'LAMINAR_TRIAL=linux-login','/usr/lib/laminar/laminar-host',
        ':81','127.0.0.1:8789','--pair','--pair-auto','--no-audio')
    for _ in range(100):
        report = cmd('journalctl','-b','-u','test-host','-o','cat','--no-pager')
        code = re.search(r'^Pair ([0-9]+)',report,re.M)
        if code:
            break
        sleep(.15)
    else:
        raise RuntimeError(report)
    cmd('newcomer','apps','127.0.0.1:8789',code[1],saved)
    check(cmd('newcomer','login-row',saved)=='on','paired login offer')
    for _ in range(60):
        if paired.exists() and json.loads(paired.read_text())['devices']:
            break
        sleep(.1)
    else:
        raise RuntimeError('host never published the pairing')
    cmd('systemctl','stop','test-host','test-x')
    wait_port(False)
    if phase == 'single':
        test_remove_viewer(user)


def test_remove_viewer(user):
    # A separate removal process doesn't inherit the sharing host's --view-only.
    good = paired.read_bytes()
    key = json.loads(good)['devices'][0]['key']
    addr = '127.0.0.1:8790'
    for display, args in [(':82',['laminar-host',':82',addr,'--view-only']),
                          (':83',['laminar-host',':83',addr]), ('wayland',['laminar-wayland',addr])]:
        vault = Path('/home/tester/.laminar',f'host-{display}-{addr}')
        vault.write_text(json.dumps(dict(cert=[],key=[],pin='a',secret=[],id=1,login_key=key,
                                         others=[dict(pin='b',secret=[],id=2)])))
        vault.chmod(0o600)
        os.chown(vault,uid,-1)
        remaining = cmd(*user,'/usr/lib/laminar/'+args[0],*args[1:],'--remove-viewer','0000000000000002')
        check(remaining.startswith('0000000000000001 ') and json.loads(paired.read_bytes())['devices']==[],
              display+' removal publishes no sign-in keys')
        paired.write_bytes(good)


def test_mounts():
    account = paired.parent
    good = paired.read_bytes()

    def cover():
        cmd('mount','-t','tmpfs','-o','size=64k','tmpfs',account)

    cover()
    switch('on')
    check(paired.read_bytes()==good,'on detaches mount before checking account')
    cover()
    cover()
    switch('off')
    check(not account.exists(),'off detaches stacked mounts')
    cmd('useradd','second')
    other = cmd('id','-u','second')
    for fail in (False, True):
        switch('on')
        switch('on',other)
        # Put the obstacle on the first entry, whichever order the filesystem uses.
        account, later = paired.parent.parent.iterdir()
        keys = account/'paired.json'
        keys.write_bytes(good)
        keys.chmod(0o600)
        os.chown(keys,int(account.name),-1)
        wait_port(True)
        # A real list must stay revoked even if the rename fails and the mount goes away.
        old = paired.parents[2]/f'removing-{account.stat().st_ino}'
        if fail:
            (old/'busy').mkdir(parents=True)
        cover()
        result = sp.run([helper,'allow','remove'],timeout=15)
        check((result.returncode!=0)==fail and not later.exists() and
              account.exists()==fail and not (paired.parents[2]/'linux.json').exists() and
              sp.run(['systemctl','is-enabled','--quiet','laminar-login']).returncode!=0 and
              sp.run(['systemctl','is-active','--quiet','laminar-login']).returncode!=0,
              'remove with two accounts and '+('failed rename' if fail else 'mount'))
    (old/'busy').rmdir()
    old.rmdir()
    switch('on',later.name)
    sleep(2)
    cmd('systemctl','is-active','laminar-login')
    wait_port(False)
    check(keys.read_bytes()==good and cmd(helper,'allow','list')==later.name,'failed cleanup stays revoked')
    switch('on',account.name)
    check(not keys.exists(),'enabling again starts with an empty directory')
    switch('off',other)


def fake():
    # PAM starts a real local graphical session for a normal uid on a spare VT.
    write('/etc/pam.d/test-greeter','account required pam_permit.so\nsession required pam_systemd.so class=greeter type=x11\n')
    cmd('systemd-run','--unit=false-greeter','--uid=tester','-p','PAMName=test-greeter',
        '-p','TTYPath=/dev/tty9','-p','StandardInput=tty','-E','XDG_SEAT=seat0',
        '-E','XDG_VTNR=9','/usr/bin/sleep','60')
    cmd('chvt','9')
    s = wait_for('greeter',12)
    if s['Name']!='tester' or s['Type']!='x11' or s['Remote']!='no':
        raise RuntimeError('INVALID false greeter fixture')
    for _ in range(20):
        wait_port(False,.2)
        sleep(.1)
    check(seat().get('Id')==s['Id'],'ordinary account calling itself greeter refused')
    cmd('loginctl','terminate-session',s['Id'])
    cmd('chvt','1')


def parts():
    keeper = cmd('systemctl','show','-p','MainPID','--value','laminar-login')
    found = {}
    for pid in Path(f'/proc/{keeper}/task/{keeper}/children').read_text().split():
        task = Path('/proc',pid)
        args = (task/'cmdline').read_bytes().split(b'\0')
        role = 'fetch' if args[0].endswith(b'laminar-fetch') else args[1].decode()
        info = dict(line.split(':',1) for line in (task/'status').read_text().splitlines())
        assert int(info['Uid'].split()[0]) and int(info['NoNewPrivs']) and int(info['Seccomp']) == 2
        for key in ('CapEff','CapPrm','CapBnd','CapAmb','CapInh'):
            assert int(info[key],16) == (1<<21 if role=='fetch' else 0), (role,key)
        found[role] = task
    check(set(found)=={'hand','door','fetch'},'child privileges')
    return found['hand']


def test_lists():
    good = paired.read_bytes()

    def restore():
        paired.unlink(missing_ok=True)
        paired.write_bytes(good)
        paired.chmod(0o600)
        os.chown(paired,uid,-1)
        wait_port(True)

    for problem in ('link','fifo','oversize','foreign','broken','hardlink'):
        paired.unlink()
        if problem == 'link':
            paired.symlink_to('/dev/null')
        elif problem == 'fifo':
            os.mkfifo(paired,0o600)
        elif problem == 'oversize':
            paired.write_bytes(good+b' '*16384)
        elif problem == 'broken':
            paired.write_bytes(b'{')
        else:
            paired.write_bytes(good)
            if problem == 'hardlink':
                os.link(paired,paired.with_name('second'))
        if problem != 'link':
            paired.chmod(0o600)
            if problem != 'foreign':
                os.chown(paired,uid,-1)
        wait_port(False)
        restore()
        row('PASS list '+problem)
    with sp.Popen(viewer+['30'],stdout=sp.PIPE,text=True) as proc:
        for line in proc.stdout:
            if 'whole picture' in line:
                break
        else:
            raise RuntimeError('no connection to revoke')
        if proc.poll() is not None:
            raise RuntimeError('INVALID connection ended before revocation')
        paired.write_text('{"devices":[]}')
        check(proc.wait(timeout=4)==0,'removing device closes open connection')
    wait_port(False)
    restore()


def qemu(**event):
    send(**event)
    if link.read(1)!=b'+':
        raise RuntimeError('missing QEMU reply')


def compare():
    if phase == 'double':
        outputs = [p.parent for p in Path('/sys/class/drm').glob('card*-*/status')
                   if p.read_text().strip() == 'connected' and (p.parent/'enabled').read_text().strip() == 'enabled']
        check(len(outputs) == 2,'two connected active outputs')
    out = cmd(*viewer,'4','wait','1','keep','/root/view.ppm')
    check('Keyboard '+layout in out and 'kind 4' in out,'keyboard layout '+layout)
    frame = io.BytesIO()
    Image.open('/root/view.ppm').save(frame,format='PNG')
    qemu(frame=base64.b64encode(frame.getvalue()).decode())


def submit(value, *more, seconds=18):
    # GDM and LightDM both have a separate step for the account name.
    before = [] if disk=='sddm' else ['letters','tester','enter','wait','1.8']
    return viewer+[str(seconds),*before,'letters',value,*more]


def sign_in(*more):
    # SDDM can kill the session it has just started: it has the kernel send signal
    # 63 (VirtualTerminal.cpp, ACQUIRE_DISPLAY_SIGNAL) when its terminal comes up,
    # and that can arrive after exec has dropped the handler. It does so without
    # Laminar too. Count it and sign in again, but never take it for a pass.
    for _ in range(3):
        since = '@'+str(int(time.time()))
        out = cmd(*submit(password,'enter',*more))
        if disk!='sddm':
            break
        sleep(1)
        if 'sddm-helper exited with 63' not in cmd('journalctl','-b','_COMM=sddm','--since',since,'--no-pager','-o','cat'):
            break
        row('SDDM killed the new session, once more')
        if count.exists():
            check(count.read_text().split()[:1]==['0'],'no stray key before the session ended')
            count.unlink()
        ready()
        wait_port(True)
    wait_for('user')
    return out


def restart():
    cmd('systemctl','restart',dm)
    ready()
    wait_port(True)


def login():
    count.unlink(missing_ok=True)
    result = sign_in()
    check('Keyboard '+layout in result,'sign-in layout '+layout)
    wait_port(False)
    row('PASS signed in, listener closed')
    if disk=='sddm':
        observe()
    # LightDM can lose a sign-out in the first second of a session.
    check(observe()['hits']==0,'no stray key')
    logout()
    row('PASS greeter returned after sign-out')


def held_buffer():
    hand = parts()
    count.unlink(missing_ok=True)
    # Stop this guest's own hand mid-copy. Verify it really holds a dma-buf.
    with sp.Popen(submit(password,'held'),stdin=sp.PIPE,stdout=sp.PIPE,text=True) as proc:
        sleep(5)
        end = now()+6
        assert b'laminar-login\x00hand\x00' in (hand/'cmdline').read_bytes()
        pid = os.pidfd_open(int(hand.name))
        def holding():
            return any('dmabuf' in os.readlink(p) for p in (hand/'fd').iterdir())
        while now()<end:
            try:
                if not holding():
                    continue
            except FileNotFoundError:
                if not hand.exists():
                    raise
                continue
            signal.pidfd_send_signal(pid,signal.SIGSTOP)
            sleep(.03)
            if re.search(r'^State:\s+T', (hand/'status').read_text(), re.M) and holding():
                break
            signal.pidfd_send_signal(pid,signal.SIGCONT)
        else:
            raise RuntimeError('INVALID did not catch a held buffer')
        if seat().get('Class')!='greeter':
            raise RuntimeError('wrong session before local Enter')
        if proc.poll() is not None:
            raise RuntimeError('INVALID connection ended before local Enter')
        print('go',file=proc.stdin,flush=True)
        if not any('key sent while stopped' in line for line in proc.stdout):
            raise RuntimeError('INVALID no key sent with held buffer')
        qemu(key='ret')
        wait_for('user')
        wait_port(False)
        check(not hand.exists(),'LightDM retired the stopped hand and held buffer')
        proc.wait(timeout=5)
        os.close(pid)
        check(observe()['hits']==0,'LightDM no stray key with held buffer')
    logout()


def single():
    parts()
    compare()
    test_lists()
    check('Nothing kind 4' in cmd(*viewer,'3','letters','abc💡'),'unavailable character refused')
    qemu(key='caps_lock')
    sleep(.6)
    check('Nothing kind 5' in cmd(*viewer,'3','letters','abc'),'Caps Lock refused')
    cmd('systemctl','restart','laminar-login')
    wait_port(True)
    check('Nothing kind 5' in cmd(*viewer,'3','letters','abc'),'Caps Lock already on at keyboard creation')
    qemu(key='caps_lock')
    sleep(.6)
    since='@'+str(int(time.time()))
    cmd(*submit('badbad','enter',seconds=6))
    rejected(since)
    row('PASS wrong password refused')
    restart()
    login()
    if disk=='lightdm':
        held_buffer()
    test_mounts()


def stress():
    invalid = 0
    for i in range(1,trials+1):
        count.unlink(missing_ok=True)
        # Keep sending until the seat changes. A trace must include a post-Enter key.
        out = sign_in('race')
        wait_port(False)
        try:
            stats = observe()
            if not re.search(r'^[1-9][0-9]* keys after Enter$',out,re.M):
                raise RuntimeError('no racing key')
        except RuntimeError as e:
            invalid += 1
            row('INVALID',trial=i,reason=str(e))
        else:
            if stats['hits']:
                raise RuntimeError(f"trial {i} stray keys {stats['hits']}")
            row('PASS zero stray keys',trial=i,focus=stats['focus_ms'])
        logout()
    if invalid:
        raise RuntimeError(f'{invalid} INVALID of {trials}')


labels = {}


def listener(s):
    minimum = re.search(r'^\s*UID_MIN\s+(\d+)',Path('/etc/login.defs').read_text(),re.M)
    row('GDM',name=s['Name'],uid=s['User'],service=s.get('Service'),backend=s['Type'],
        minimum='UID_MIN='+(minimum[1] if minimum else '1000'))
    if not re.fullmatch(r'gdm(-greeter(-\d+)?)?',s['Name']):
        raise RuntimeError('unexpected GDM account')
    try:
        wait_port(True)
    finally:
        contexts()
    check(set(labels)=={'keep','hand','door','fetch'} and '?' not in labels.values(),'process labels')


def contexts():
    # ps -eZ with arguments to distinguish the three laminar-login processes.
    for line in cmd('ps','-eww','-o','label=,args=').splitlines():
        fields = line.split()
        if len(fields)>=3 and fields[1] in (helper,'/usr/libexec/laminar/laminar-fetch'):
            labels[fields[2] if fields[1]==helper else 'fetch'] = fields[0]
    row('SELinux processes', **{role:role+'='+labels.get(role,'absent') for role in ('keep','fetch','hand','door')})


def avcs():
    p = sp.run(['ausearch','--input-logs','-m','AVC','-ts','boot'],capture_output=True,text=True,timeout=45)
    if p.stdout:
        row('AVC '+phase,records=p.stdout)
    if p.returncode and (p.returncode!=1 or p.stderr.strip()!='<no matches>'):
        row('ausearch failed',reason=p.stderr)
        p.check_returncode()
    cmd('systemctl','is-active','auditd')
    kept = cmd('auditctl','-s')
    if not re.search(r'^lost\s+0$',kept,re.M):
        raise RuntimeError('incomplete audit log: '+kept)
    named = re.search(r'\b(?:comm|exe|path|name|scontext|tcontext)="?\S*(?:laminar|newcomer)',p.stdout,re.I)
    involved = set(re.findall(r'\b[st]context=(\S+)',p.stdout)).intersection(labels.values())
    check(not named and not involved,'no Laminar AVCs '+phase)


fedora = False
done = 'error'
try:
    disk,phase,n = re.search(r'\bsignin=(\w+),(\w+),(\d+)',Path('/proc/cmdline').read_text()).groups()
    trials = int(n)
    dm = 'gdm3' if disk=='gdm' else disk
    fedora = disk=='fedora'
    if fedora:
        disk = dm = 'gdm'
        mode = cmd('getenforce')
        check(mode=='Enforcing','SELinux '+mode+' '+phase)
    layout = {'german':'de','french':'fr'}.get(phase,'us')
    uid = int(cmd('id','-u','tester'))
    paired = Path('/var/lib/laminar/login/Paired',str(uid),'paired.json')
    password = Path('/root/password').read_text().strip()+{'de':'yZ@ü','fr':'azé1'}.get(layout,'')
    cmd('chpasswd',input='tester:'+password+'\n')
    setup(layout)
    pair()
    if phase=='single':
        fake()
    cmd('systemctl','start',dm)
    s = ready()
    if fedora:
        listener(s)
    else:
        wait_port(True)
    {'single':single,'german':login,'french':login,'double':compare,'stress':stress}[phase]()
    switch('off')
    wait_port(False)
    check(not paired.parent.exists() and not (paired.parents[2]/'linux.json').exists() and
          sp.run(['systemctl','is-enabled','--quiet','laminar-login']).returncode!=0,'switch off')
except Exception:
    log(traceback.format_exc())
    log(cmd('journalctl','-b','-u','laminar-login','--no-pager'))
    log(cmd('journalctl','-b','--since','-3min','-o','short-precise','--no-pager'))
    if shutil.which('coredumpctl'):
        log(sp.run(['coredumpctl','list','--no-pager'],capture_output=True,text=True).stdout)
    log(sp.run(['loginctl'],capture_output=True,text=True).stdout)
else:
    done = 'ok'
finally:
    if fedora:
        try:
            avcs()
        except Exception:
            log(traceback.format_exc())
            row('FAIL SELinux audit',phase=phase)
            done = 'error'
    send(done=done)
