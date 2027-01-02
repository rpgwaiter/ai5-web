// locate the 778 nonzero pixels on surface 2 after DEMO.MES standalone run
use std::fs::File;
use std::path::PathBuf;
use ai5_core::{Archive, Compression, GameFiles, Vm};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
struct DirFiles { dir: PathBuf, mes: Archive<File>, data: Archive<File>, bg: Archive<File> }
impl GameFiles for DirFiles {
    fn mes(&mut self, n:&str)->Option<Vec<u8>>{self.mes.read_by_name(&n.to_ascii_uppercase(),Compression::Lzss).ok()}
    fn data(&mut self, n:&str)->Option<Vec<u8>>{self.data.read_by_name(&n.to_ascii_uppercase(),Compression::Lzss).ok()}
    fn cg(&mut self, n:&str)->Option<Vec<u8>>{self.bg.read_by_name(&n.to_ascii_uppercase(),Compression::Raw).ok()}
    fn save(&mut self, n:&str)->Option<Vec<u8>>{std::fs::read(self.dir.join(n.to_ascii_uppercase())).ok()}
}
fn main(){
    let dir=std::env::var_os("YUNO_GAME_DIR").unwrap();
    let open=|n:&str| Archive::open(File::open(PathBuf::from(&dir).join(n)).unwrap()).unwrap();
    let files=DirFiles{dir:PathBuf::from(&dir),mes:open("MES.ARC"),data:open("DATA.ARC"),bg:open("BG.ARC")};
    let mut vm=Vm::new(Box::new(files));
    let clock=Arc::new(AtomicU32::new(0));let c=clock.clone();
    vm.now_ms=Box::new(move||c.fetch_add(1,Ordering::SeqCst));
    let _=vm.run_mes_bounded("DEMO.MES",100);
    for _ in 0..100000 { let r=vm.run_bounded(100); if vm.park_reason()!=Some(ai5_core::ParkReason::TimeBudget){break;} let _=r; }
    for (i,s) in vm.graphics.surfaces.iter().enumerate(){
        let nz:Vec<(usize,usize)>=s.pixels.iter().enumerate().filter(|(_,p)|**p!=0).map(|(idx,_)|{let w=s.width as usize;(idx%w,idx/w)}).collect();
        if !nz.is_empty(){
            let minx=nz.iter().map(|p|p.0).min().unwrap();let maxx=nz.iter().map(|p|p.0).max().unwrap();
            let miny=nz.iter().map(|p|p.1).min().unwrap();let maxy=nz.iter().map(|p|p.1).max().unwrap();
            println!("surface {}: {} nonzero px, bbox x{}-{} y{}-{}, first indices {:?}",i,nz.len(),minx,maxx,miny,maxy,&nz[..nz.len().min(5)]);
        }
    }
    println!("screen={} DST_SURFACE={}",vm.graphics.screen,vm.mem.sys16(1).unwrap_or(0));
    println!("--- trace (graphics/palette/screen syscalls) ---");
    for l in vm.take_trace() {
        if l.contains("graphics") || l.contains("palette") || l.contains("screen_surface") || l.contains("load_image") {
            println!("{}", l);
        }
    }
}
