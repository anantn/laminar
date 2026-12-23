# The door on a Mac or Linux, with this script as the hand: door_test.py target/debug/laminar-door
import os,socket,struct,subprocess,time,sys
r1,w1=os.pipe(); r2,w2=os.pipe()
p=subprocess.Popen([sys.argv[1],str(r1),str(w2)],pass_fds=(r1,w2)); os.close(r1); os.close(w2); time.sleep(.5)
got=b""
def nxt():
    global got
    while len(got)<7 or len(got)<7+struct.unpack(">H",got[5:7])[0]: got+=os.read(r2,65536)
    n=struct.unpack(">H",got[5:7])[0]; m=(got[0],struct.unpack(">I",got[1:5])[0],got[7:7+n]); got=got[7+n:]; return m
def say(k,c,b=b""): os.write(w1,bytes([k])+struct.pack(">IH",c,len(b))+b)
def dial(): return socket.create_connection(("127.0.0.1",8795),3)
a=dial(); assert nxt()==(1,1,b""); a.sendall(struct.pack(">H",48)+b"x"*48); assert nxt()==(2,1,b"x"*48)
say(2,1,b"y"*60000); d=b""
while len(d)<60002: d+=a.recv(65536)
assert d==struct.pack(">H",60000)+b"y"*60000
b=dial(); assert nxt()==(1,2,b""); c=dial(); assert nxt()==(1,3,b"")
e=dial(); e.settimeout(2); assert e.recv(9)==b"", "a fourth from one address"
b.sendall(struct.pack(">H",600)); m=nxt(); assert m==(4,2,b""),m   # too long: closed, with the blame
c.close(); assert nxt()==(3,3,b"")
say(4,1); a.settimeout(2); assert a.recv(9)==b""
for i in range(2):
    f=dial(); c_=nxt()[1]; say(4,c_); f.settimeout(2); assert f.recv(9)==b""
g=dial(); g.settimeout(2)
try: assert g.recv(9)==b"", "should have to wait"
except ConnectionResetError: pass
time.sleep(31)
h=dial(); h_=nxt()[1]; big=b"z"*60000   # reads nothing and sends a lot: the door still takes what the hand says
import threading
def flood():
    try:
        while True: h.sendall(struct.pack(">H",8)+b"q"*8)
    except OSError: pass
threading.Thread(target=flood,daemon=True).start()
t=time.time()
for i in range(200): say(2,h_,big)
print("200 records to one that reads nothing: %.1f s"%(time.time()-t)); assert time.time()-t<15
while (m:=nxt())[0]!=3: assert m[0]==2
h.close()
os.close(w1); print("door ends with its hand:", p.wait(3)); print("ok")
