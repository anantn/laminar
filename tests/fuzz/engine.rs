use super::*;
mod driver;

#[test]
#[ignore]
fn feedback() {
    driver::run(&[&[0; 32], &[0; 20], &[255; 24]], |data| {
        let mut tx = Tx::default();
        let mut canvas = Canvas::new(128, 128);
        canvas.generation = 1;
        tx.encoder.seed(canvas);
        let _ = tx.encoder.canvas.differences(0, data);
        let mut p = data.to_vec();
        if p.len() >= 4 {
            seal(0, &mut p);
        }
        let _ = tx.packet(MS, &p, 0, &mut Costs::default());
        let _ = tx.resume(data);
        let _ = tx.reshape(data, 129, 96);
    });
}
#[test]
#[ignore]
fn receiver() {
    let mut frame = vec![0; 12];
    frame.push(END);
    frame.extend(1u32.to_le_bytes());
    frame.extend([0; 16]);
    frame.extend([0, 0, 5, 0, 0, 1, 2, 3, 4]);
    let mut group = frame.clone();
    group[12] |= GROUP;
    group.drain(21..33);
    driver::run(
        &[&frame, &group, &[0; 20], &[0; 1200], &[0, 1, 2, 3, 4]],
        |data| {
            let mut rx = Rx {
                canvas: Canvas::new(128, 96),
                ..Default::default()
            };
            let mut p = data.to_vec();
            if p.len() >= 4 {
                seal(0, &mut p);
            }
            let mut c = Costs::default();
            let _ = rx.packet(MS, &p, 0, &mut c);
            let _ = rx.poll(10 * MS, &mut [0; MAX], &mut c);
            let _ = Group::read(rx.canvas.grid, data);
            let _ = codec::decode(data, &[0; 4096], 1, None);
            let _ = canvas::Staging::default().push(&mut Canvas::new(128, 96), data, true);
            let _ = background::unpack(rx.canvas.grid, data);
        },
    );
}
