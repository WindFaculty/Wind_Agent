//! Vi du minh hoa cho WindAgent V2 — trinh soan thao Rust.
//! Tep nay kiem tra hien thi ky tu khong phai ASCII (tieng Viet co dau)
//! va ket thuc dong kieu CRLF. Khong can bien dich.
//!
//! Ghi chu: "Tác vụ" ở đây chỉ là mô phỏng, không chạy thật.

use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Display};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Trạng thái của một tác vụ trong hàng đợi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrangThai {
    ChoXuLy,
    DangChay,
    HoanThanh,
    ThatBai,
}

impl Display for TrangThai {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let nhan = match self {
            TrangThai::ChoXuLy => "chờ xử lý",
            TrangThai::DangChay => "đang chạy",
            TrangThai::HoanThanh => "hoàn thành",
            TrangThai::ThatBai => "thất bại",
        };
        write!(f, "{nhan}")
    }
}

/// Mức độ ưu tiên — số càng nhỏ càng được chạy trước.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct UuTien(pub u8);

impl Default for UuTien {
    fn default() -> Self {
        UuTien(100)
    }
}

/// Một tác vụ có thể được lập lịch.
#[derive(Debug, Clone)]
pub struct TacVu {
    pub ma: String,
    pub ten: String,
    pub trang_thai: TrangThai,
    pub uu_tien: UuTien,
    pub tao_luc: Instant,
    pub ghi_chu: Option<String>,
}

impl TacVu {
    /// Tạo tác vụ mới ở trạng thái chờ xử lý.
    pub fn moi(ma: impl Into<String>, ten: impl Into<String>) -> Self {
        Self {
            ma: ma.into(),
            ten: ten.into(),
            trang_thai: TrangThai::ChoXuLy,
            uu_tien: UuTien::default(),
            tao_luc: Instant::now(),
            ghi_chu: None,
        }
    }

    /// Đánh dấu tác vụ đã hoàn thành sau khi chạy xong.
    pub fn hoan_thanh(&mut self) {
        self.trang_thai = TrangThai::HoanThanh;
    }

    /// Trả về thời gian đã chờ kể từ lúc tạo.
    pub fn da_cho(&self) -> Duration {
        self.tao_luc.elapsed()
    }
}

/// Hàng đợi đơn giản, an toàn khi chia sẻ giữa nhiều luồng.
#[derive(Debug, Default)]
pub struct HangDoi {
    noi_bo: Arc<Mutex<BTreeMap<(UuTien, String), TacVu>>>,
}

impl HangDoi {
    pub fn new() -> Self {
        Self::default()
    }

    /// Thêm một tác vụ vào hàng đợi.
    pub fn them(&self, tac_vu: TacVu) -> Result<(), String> {
        let khoa = (tac_vu.uu_tien, tac_vu.ma.clone());
        let mut noi_bo = self.noi_bo.lock().map_err(|e| e.to_string())?;
        if noi_bo.contains_key(&khoa) {
            return Err(format!("Mã tác vụ đã tồn tại: {}", tac_vu.ma));
        }
        noi_bo.insert(khoa, tac_vu);
        Ok(())
    }

    /// Lấy ra tác vụ có ưu tiên cao nhất.
    pub fn lay_tiep_theo(&self) -> Option<TacVu> {
        let mut noi_bo = self.noi_bo.lock().ok()?;
        let khoa = noi_bo.keys().next().cloned()?;
        noi_bo.remove(&khoa)
    }

    /// Đếm số tác vụ theo từng trạng thái.
    pub fn thong_ke(&self) -> HashMap<&'static str, usize> {
        let mut ket_qua = HashMap::new();
        let noi_bo = match self.noi_bo.lock() {
            Ok(guard) => guard,
            Err(_) => return ket_qua,
        };
        for tac_vu in noi_bo.values() {
            let khoa = match tac_vu.trang_thai {
                TrangThai::ChoXuLy => "cho_xu_ly",
                TrangThai::DangChay => "dang_chay",
                TrangThai::HoanThanh => "hoan_thanh",
                TrangThai::ThatBai => "that_bai",
            };
            *ket_qua.entry(khoa).or_insert(0) += 1;
        }
        ket_qua
    }
}

/// Kết quả chạy một tác vụ, kèm thông điệp cho người dùng.
#[derive(Debug)]
pub struct KetQua {
    pub thanh_cong: bool,
    pub thong_diep: String,
    pub thoi_gian: Duration,
}

impl KetQua {
    pub fn ok(thong_diep: impl Into<String>, thoi_gian: Duration) -> Self {
        Self {
            thanh_cong: true,
            thong_diep: thong_diep.into(),
            thoi_gian,
        }
    }

    pub fn loi(thong_diep: impl Into<String>) -> Self {
        Self {
            thanh_cong: false,
            thong_diep: thong_diep.into(),
            thoi_gian: Duration::ZERO,
        }
    }
}

/// Chạy một tác vụ và trả về kết quả tương ứng.
///
/// Hàm này chỉ mô phỏng: tác vụ có tiền tố `loi-` sẽ thất bại.
pub fn chay(tac_vu: &TacVu) -> KetQua {
    let bat_dau = Instant::now();
    if tac_vu.ma.starts_with("loi-") {
        return KetQua::loi(format!("Tác vụ {} thất bại theo kịch bản", tac_vu.ma));
    }
    let thong_diep = format!(
        "Đã chạy '{}' với ưu tiên {} sau {} ms",
        tac_vu.ten,
        tac_vu.uu_tien.0,
        bat_dau.elapsed().as_millis()
    );
    KetQua::ok(thong_diep, bat_dau.elapsed())
}

/// Lọc danh sách tác vụ theo trạng thái cho trước.
pub fn loc_theo_trang_thai<'a>(
    danh_sach: &'a [TacVu],
    trang_thai: TrangThai,
) -> Vec<&'a TacVu> {
    danh_sach
        .iter()
        .filter(|tac_vu| tac_vu.trang_thai == trang_thai)
        .collect()
}

/// In bảng tóm tắt ra stdout, dùng cho chế độ gỡ lỗi.
pub fn in_tom_tat(danh_sach: &[TacVu]) {
    println!("{:<12} {:<24} {:<14} {}", "Mã", "Tên", "Trạng thái", "Ưu tiên");
    for tac_vu in danh_sach {
        println!(
            "{:<12} {:<24} {:<14} {}",
            tac_vu.ma,
            tac_vu.ten,
            tac_vu.trang_thai.to_string(),
            tac_vu.uu_tien.0
        );
    }
}
