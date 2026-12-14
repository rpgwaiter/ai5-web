use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

/// Parse the ai5 archive header and list entries without needing full linking.
fn main() {
    let arc_path = "Games/YUNO/MES.ARC";
    let mut source = File::open(arc_path).expect("open");
    
    // Read file size
    let archive_size = source.seek(SeekFrom::End(0)).expect("seek end");
    source.seek(SeekFrom::Start(0)).expect("seek start");
    
    // Read header: number of files (little-endian u32)
    let mut head = [0u8; 4];
    source.read_exact(&mut head).expect("read header");
    let nr_files = u32::from_le_bytes(head);
    
    println!("Archive has {} files", nr_files);
    
    // Try each candidate name length and field order
    let NAME_LENGTHS: [usize; 6] = [0x0c, 0x10, 0x14, 0x1e, 0x20, 0x100];
    const INDEX_OFFSET: u32 = 4;
    
    let mut layout_found = false;
    for &len in NAME_LENGTHS.iter() {
        if !layout_found && nr_files == 0 { continue }
        
        // Skip ahead to the third entry and read its offset/size
        let stride = len + 8;
        let probe_offset = INDEX_OFFSET + (3 * stride) as u64;
        source.seek(SeekFrom::Start(probe_offset)).expect("seek probe");
        let mut probe = vec![0u8; 2 * stride];
        source.read_exact(&mut probe).expect("read probe");
        
        // Try both field orders (offset before size, or vice versa)
        for (off_field, size_field) in [(len + 4, len), (len, len + 4)].iter() {
            let fst_a = u32::from_le_bytes([probe[*off_field], probe[*off_field + 1], probe[*off_field + 2], probe[*off_field + 3]]);
            let fst_b = u32::from_le_bytes([probe[*size_field], probe[*size_field + 1], probe[*size_field + 2], probe[*size_field + 3]]);
            let snd_a = u32::from_le_bytes([probe[(len as usize + stride + *off_field) % (2 * stride)], probe[(len as usize + stride + *off_field) % (2 * stride) + 1], probe[(len as usize + stride + *off_field) % (2 * stride) + 2], probe[(len as usize + stride + *off_field) % (2 * stride) + 3]]);
            let snd_b = u32::from_le_bytes([probe[(len as usize + stride + *size_field) % (2 * stride)], probe[(len as usize + stride + *size_field) % (2 * stride) + 1], probe[(len as usize + stride + *size_field) % (2 * stride) + 2], probe[(len as usize + stride + *size_field) % (2 * stride) + 3]]);
            let thd_a = u32::from_le_bytes([probe[2 * stride + len], probe[2 * stride + len + 1], probe[2 * stride + len + 2], probe[2 * stride + len + 3]]);
            let thd_b = u32::from_le_bytes([probe[2 * stride + len + 4], probe[2 * stride + len + 5], probe[2 * stride + len + 6], probe[2 * stride + len + 7]]);
            
            let off_key = fst_a ^ ((INDEX_OFFSET + nr_files * stride as u32) % (4 * 1024)); // Simplified guess
            
            println!("Trying layout: name_len={} offset_field={} size_field={}", len, off_field, size_field);
        }
        
        if layout_found { break }
    }
}
