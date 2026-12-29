//! 順位表のQtモデル。
#![allow(clippy::too_many_arguments)] // QMLから渡す絞り込み条件
use crate::rows::{text, Filter, Rows, COLUMNS};
use cxx_qt::CxxQtType;
use cxx_qt_lib::{QByteArray, QHash, QHashPair_i32_QByteArray, QModelIndex, QString, QVariant};
use serde_json::Value as V;
use std::pin::Pin;

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
        include!("cxx-qt-lib/qmodelindex.h");
        type QModelIndex = cxx_qt_lib::QModelIndex;
        include!("cxx-qt-lib/qvariant.h");
        type QVariant = cxx_qt_lib::QVariant;
        include!("cxx-qt-lib/qhash.h");
        type QHash_i32_QByteArray = cxx_qt_lib::QHash<cxx_qt_lib::QHashPair_i32_QByteArray>;
        include!(<QtCore/QAbstractTableModel>);
        type QAbstractTableModel;
    }
    unsafe extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[base = QAbstractTableModel]
        #[qproperty(i32, total)]
        #[qproperty(i32, visible_count)]
        type RankModel = super::RankModelRust;

        #[inherit]
        #[cxx_name = "beginResetModel"]
        fn begin_reset_model(self: Pin<&mut RankModel>);
        #[inherit]
        #[cxx_name = "endResetModel"]
        fn end_reset_model(self: Pin<&mut RankModel>);

        #[qinvokable]
        #[cxx_override]
        #[cxx_name = "rowCount"]
        fn row_count(self: &RankModel, parent: &QModelIndex) -> i32;
        #[qinvokable]
        #[cxx_override]
        #[cxx_name = "columnCount"]
        fn column_count(self: &RankModel, parent: &QModelIndex) -> i32;
        #[qinvokable]
        #[cxx_override]
        fn data(self: &RankModel, index: &QModelIndex, role: i32) -> QVariant;
        #[qinvokable]
        #[cxx_override]
        #[cxx_name = "roleNames"]
        fn role_names(self: &RankModel) -> QHash_i32_QByteArray;

        #[qinvokable]
        fn title(self: &RankModel, column: i32) -> QString;
        #[qinvokable]
        fn load(self: Pin<&mut RankModel>, json: &QString) -> bool;
        #[qinvokable]
        fn filter(
            self: Pin<&mut RankModel>,
            text: &QString,
            market: &QString,
            sector: &QString,
            budget: f64,
            favorite: bool,
            limit: i32,
            outside: bool,
        );
        /// 同じ列をもう一度選ぶと逆順、3回目で順位順に戻る。
        #[qinvokable]
        #[cxx_name = "sortBy"]
        fn sort_by(self: Pin<&mut RankModel>, column: i32) -> QString;
        #[qinvokable]
        #[cxx_name = "rowJson"]
        fn row_json(self: &RankModel, row: i32) -> QString;
        #[qinvokable]
        #[cxx_name = "findCode"]
        fn find_code(self: &RankModel, code: &QString) -> i32;
        #[qinvokable]
        fn sectors(self: &RankModel) -> QString;
    }
}
#[derive(Default)]
pub struct RankModelRust {
    total: i32,
    visible_count: i32,
    rows: Rows,
}
const DISPLAY: i32 = 0;
const SIGN: i32 = 257;
impl qobject::RankModel {
    fn row_count(&self, parent: &QModelIndex) -> i32 {
        if parent.is_valid() {
            0
        } else {
            self.rows.shown.len() as i32
        }
    }
    fn column_count(&self, parent: &QModelIndex) -> i32 {
        if parent.is_valid() {
            0
        } else {
            COLUMNS.len() as i32
        }
    }
    fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
        let key = COLUMNS.get(index.column() as usize).map(|c| c.1);
        let (Some(r), Some(key)) = (self.at(index.row()), key) else {
            return QVariant::default();
        };
        match role {
            DISPLAY => QVariant::from(&QString::from(text(r, key).as_str())),
            SIGN => {
                let v = match key {
                    "net" | "score" => r[key].as_f64(),
                    "outcome" => r[key]["trade"].as_f64(),
                    _ => None,
                };
                QVariant::from(&v.map_or(0, |v| {
                    if v > 0. {
                        1
                    } else if v < 0. {
                        -1
                    } else {
                        0
                    }
                }))
            }
            _ => QVariant::default(),
        }
    }
    fn role_names(&self) -> QHash<QHashPair_i32_QByteArray> {
        let mut h = QHash::<QHashPair_i32_QByteArray>::default();
        h.insert(DISPLAY, QByteArray::from("display"));
        h.insert(SIGN, QByteArray::from("sign"));
        h
    }
    fn title(&self, column: i32) -> QString {
        QString::from(COLUMNS.get(column as usize).map_or("", |c| c.0))
    }
    fn at(&self, row: i32) -> Option<&V> {
        self.rows
            .all
            .get(*self.rows.shown.get(usize::try_from(row).ok()?)?)
    }
    fn update(mut self: Pin<&mut Self>, f: impl FnOnce(&mut Rows)) {
        self.as_mut().begin_reset_model();
        {
            let mut me = self.as_mut().rust_mut();
            f(&mut me.rows);
            me.rows.refresh();
        }
        self.as_mut().end_reset_model();
        let total = self
            .rows
            .all
            .iter()
            .filter(|r| !r["rank"].is_null())
            .count() as i32;
        let shown = self.rows.shown.len() as i32;
        self.as_mut().set_total(total);
        self.set_visible_count(shown);
    }
    fn load(self: Pin<&mut Self>, json: &QString) -> bool {
        match serde_json::from_str::<Vec<V>>(&String::from(json)) {
            Ok(v) => {
                self.update(|r| r.all = v);
                true
            }
            Err(_) => false,
        }
    }
    fn filter(
        self: Pin<&mut Self>,
        text: &QString,
        market: &QString,
        sector: &QString,
        budget: f64,
        favorite: bool,
        limit: i32,
        outside: bool,
    ) {
        let f = Filter {
            text: text.into(),
            market: market.into(),
            sector: sector.into(),
            budget,
            favorite,
            limit,
            outside,
        };
        self.update(|r| r.filter = f);
    }
    fn sort_by(mut self: Pin<&mut Self>, column: i32) -> QString {
        let c = usize::try_from(column).unwrap_or(0).min(COLUMNS.len() - 1);
        self.as_mut().update(|r| {
            r.sort = match r.sort {
                Some((x, false)) if x == c => Some((c, true)),
                Some((x, true)) if x == c => None,
                _ => Some((c, false)),
            }
        });
        QString::from(
            match self.rows.sort {
                Some((c, down)) => {
                    format!("{}（{}順）", COLUMNS[c].0, if down { "降" } else { "昇" })
                }
                None => "順位順".into(),
            }
            .as_str(),
        )
    }
    fn row_json(&self, row: i32) -> QString {
        QString::from(self.at(row).map_or("null".into(), V::to_string).as_str())
    }
    fn find_code(&self, code: &QString) -> i32 {
        let code = String::from(code);
        let i = self
            .rows
            .shown
            .iter()
            .position(|&i| self.rows.all[i]["code"] == code.as_str());
        i.map_or(-1, |i| i as i32)
    }
    fn sectors(&self) -> QString {
        let s: std::collections::BTreeSet<_> = self
            .rows
            .all
            .iter()
            .filter_map(|r| r["sector"].as_str())
            .collect();
        QString::from(serde_json::json!(s).to_string().as_str())
    }
}
