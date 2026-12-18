import AppKit
import MetalPerformanceShaders
import WebKit

// All windows are composited inside the fixture. No capture of unrelated apps.
@MainActor final class Busy {
  private var tick = -1
  private var started = false
  private var showing = false

  func update(_ pages: Pages, _ t: Double) -> Bool {
    if !started {
      started = true
      // Decode a stock nature photo locally. Never use the account picture.
      let path = "/Library/User Pictures/Nature/Leaf.heic"
      let photo = try! Data(contentsOf: URL(fileURLWithPath: path)).base64EncodedString()
      pages.web.evaluateJavaScript("""
        const bloom=document.createElement('div');
        bloom.style.cssText='position:fixed;inset:0;background:radial-gradient(ellipse at 55% 64%,#1952a0,#0b1a3a 50%,#030712);overflow:hidden';
        for(let i=0;i<9;i++){
          let fold=document.createElement('div');
          fold.style.cssText='position:absolute;left:30%;top:10%;width:30%;height:66%;border-radius:80% 18% 74% 25%;transform-origin:48% 76%;transform:rotate('+(i*31-90)+'deg);background:linear-gradient('+(125+i*4)+'deg,#0c1635 20%,#164b9d 57%,#348bef 64%,#0b2769 72%,#050e26)';
          bloom.append(fold);
        }
        let photo=document.createElement('img');
        photo.src='data:image/heic;base64,\(photo)';
        photo.style.cssText='position:absolute;right:3%;bottom:6%;width:24%;border-radius:20px;opacity:.8';
        bloom.append(photo);
        document.body.append(bloom);
        """)
    }
    if t < 4 { return true }
    if !showing && t < 28 {
      showing = true
      compete(until: epoch5 + 52)
      pages.web.evaluateJavaScript("""
        bloom.remove();
        const news=document.createElement('div');
        news.style.cssText='position:fixed;right:0;bottom:0;width:448px;height:828px;overflow:hidden;background:#fff;color:#222';
        news.innerHTML=prose(20);
        document.body.append(news);
        """)
    }
    if t < 28 {
      let next = Int(t * 30)
      if next != tick {
        tick = next
        pages.present(9, next * 2 % pages.index.count)
        pages.web.evaluateJavaScript("news.scrollTop=\(next * 5 % 4000)")
      }
    } else if showing {
      showing = false
      pages.web.evaluateJavaScript("news.remove()")
      pages.player.removeFromSuperlayer()
    }
    return false
  }

  private func compete(until end: Double) {
    // Repeated 4K post-processing with at most one command buffer in flight.
    DispatchQueue.global(qos: .utility).async {
      let gpu = MTLCreateSystemDefaultDevice()!
      let queue = gpu.makeCommandQueue()!
      let d = MTLTextureDescriptor.texture2DDescriptor(
        pixelFormat: .rgba8Unorm, width: 3840, height: 2160, mipmapped: false)
      d.usage = [.shaderRead, .shaderWrite]
      let a = gpu.makeTexture(descriptor: d)!, b = gpu.makeTexture(descriptor: d)!
      let blur = MPSImageGaussianBlur(device: gpu, sigma: 4)
      var passes = 0
      while CACurrentMediaTime() < end {
        autoreleasepool {
          let cmd = queue.makeCommandBuffer()!
          blur.encode(commandBuffer: cmd, sourceTexture: a, destinationTexture: b)
          blur.encode(commandBuffer: cmd, sourceTexture: b, destinationTexture: a)
          cmd.commit()
          cmd.waitUntilCompleted()
          if cmd.status == .completed { passes += 2 }
        }
        Thread.sleep(forTimeInterval: 0.001)
      }
      print("Competing GPU passes", passes)
    }
  }
}
