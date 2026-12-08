//! SQL Server values and type names as JSON.

use serde_json::Value;
use tiberius::{ColumnData, ColumnType};
use time::Date as CalendarDate;

use crate::db;

/// What the server would call the column, as near as the wire type says: a
/// nullable `smalldatetime` arrives as a `datetime`.
pub(super) fn type_name(column_type: ColumnType) -> &'static str {
    match column_type {
        ColumnType::Null => "null",
        ColumnType::Bit | ColumnType::Bitn => "bit",
        ColumnType::Int1 => "tinyint",
        ColumnType::Int2 => "smallint",
        ColumnType::Int4 | ColumnType::Intn => "int",
        ColumnType::Int8 => "bigint",
        ColumnType::Datetime4 => "smalldatetime",
        ColumnType::Float4 => "real",
        ColumnType::Float8 | ColumnType::Floatn => "float",
        ColumnType::Money => "money",
        ColumnType::Money4 => "smallmoney",
        ColumnType::Datetime | ColumnType::Datetimen => "datetime",
        ColumnType::Guid => "uniqueidentifier",
        ColumnType::Decimaln => "decimal",
        ColumnType::Numericn => "numeric",
        ColumnType::Daten => "date",
        ColumnType::Timen => "time",
        ColumnType::Datetime2 => "datetime2",
        ColumnType::DatetimeOffsetn => "datetimeoffset",
        ColumnType::BigVarBin => "varbinary",
        ColumnType::BigVarChar => "varchar",
        ColumnType::BigBinary => "binary",
        ColumnType::BigChar => "char",
        ColumnType::NVarchar => "nvarchar",
        ColumnType::NChar => "nchar",
        ColumnType::Xml => "xml",
        ColumnType::Udt => "udt",
        ColumnType::Text => "text",
        ColumnType::Image => "image",
        ColumnType::NText => "ntext",
        ColumnType::SSVariant => "sql_variant",
    }
}

/// One value as JSON. The column type only matters for money, which the
/// protocol delivers as a float.
pub(super) fn cell(column_type: ColumnType, data: &ColumnData<'static>) -> Value {
    let datetime = |text: String| Value::String(text);
    match data {
        ColumnData::Bit(Some(value)) => Value::Bool(*value),
        ColumnData::U8(Some(value)) => db::int(i64::from(*value)),
        ColumnData::I16(Some(value)) => db::int(i64::from(*value)),
        ColumnData::I32(Some(value)) => db::int(i64::from(*value)),
        ColumnData::I64(Some(value)) => db::int(*value),
        ColumnData::F32(Some(value)) => db::float(db::widen(*value)),
        ColumnData::F64(Some(value)) => match column_type {
            // ponytail: tiberius has already decoded money through an f64,
            // so past 2^39 (about 5.5e11) the last places are the float's
            // guess; cast the column to decimal(19,4) if that range matters.
            ColumnType::Money | ColumnType::Money4 => db::decimal(format!("{value:.4}")),
            _ => db::float(*value),
        },
        ColumnData::Numeric(Some(value)) => db::decimal(decimal(*value)),
        ColumnData::String(Some(value)) => Value::String(value.to_string()),
        ColumnData::Guid(Some(value)) => Value::String(value.to_string()),
        ColumnData::Xml(Some(value)) => Value::String(value.to_string()),
        ColumnData::Binary(Some(value)) => db::bytes(value),
        ColumnData::Date(Some(value)) => datetime(day(SQL_EPOCH, i64::from(value.days()))),
        ColumnData::Time(Some(value)) => datetime(clock(value.increments(), value.scale())),
        ColumnData::DateTime(Some(value)) => datetime(format!(
            "{}T{}",
            day(DATETIME_EPOCH, i64::from(value.days())),
            // The wire counts 1/300 s; SQL Server shows milliseconds rounded
            // to .000, .003 and .007.
            clock((u64::from(value.seconds_fragments()) * 10 + 1) / 3, 3)
        )),
        ColumnData::SmallDateTime(Some(value)) => datetime(format!(
            "{}T{}",
            day(DATETIME_EPOCH, i64::from(value.days())),
            clock(u64::from(value.seconds_fragments()) * 60, 0)
        )),
        ColumnData::DateTime2(Some(value)) => datetime(format!(
            "{}T{}",
            day(SQL_EPOCH, i64::from(value.date().days())),
            clock(value.time().increments(), value.time().scale())
        )),
        ColumnData::DateTimeOffset(Some(value)) => datetime(offset_datetime(*value)),
        // Every remaining arm is that variant's `None`.
        _ => Value::Null,
    }
}

/// `date` and `datetime2` count from year one; `datetime` counts from 1900.
const SQL_EPOCH: CalendarDate = time::macros::date!(0001 - 01 - 01);
const DATETIME_EPOCH: CalendarDate = time::macros::date!(1900 - 01 - 01);

fn day(epoch: CalendarDate, days: i64) -> String {
    match epoch.checked_add(time::Duration::days(days)) {
        Some(date) => format!(
            "{:04}-{:02}-{:02}",
            date.year(),
            u8::from(date.month()),
            date.day()
        ),
        None => format!("<day {days}>"),
    }
}

/// `increments` is a count of 10^-`scale` seconds since midnight.
fn clock(increments: u64, scale: u8) -> String {
    let unit = 10u64.pow(u32::from(scale));
    let (seconds, fraction) = (increments / unit, increments % unit);
    let time = format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        (seconds / 60) % 60,
        seconds % 60
    );
    if scale == 0 {
        time
    } else {
        format!("{time}.{fraction:0width$}", width = usize::from(scale))
    }
}

/// The wire carries a `datetimeoffset` as UTC plus the offset it was written
/// with; putting the offset back reads the value as stored.
fn offset_datetime(value: tiberius::time::DateTimeOffset) -> String {
    let time = value.datetime2().time();
    let scale = time.scale();
    let unit = i128::from(10u64.pow(u32::from(scale)));
    let per_day = 86_400 * unit;
    let local = i128::from(time.increments()) + i128::from(value.offset()) * 60 * unit;
    let days = i64::from(value.datetime2().date().days()) + (local.div_euclid(per_day) as i64);
    let increments = local.rem_euclid(per_day) as u64;
    let minutes = value.offset().abs();
    format!(
        "{}T{}{}{:02}:{:02}",
        day(SQL_EPOCH, days),
        clock(increments, scale),
        if value.offset() < 0 { '-' } else { '+' },
        minutes / 60,
        minutes % 60
    )
}

/// tiberius' own `Display` prints `-1234.-5678` for a negative value.
pub(super) fn decimal(value: tiberius::numeric::Numeric) -> String {
    let scale = usize::from(value.scale());
    if scale == 0 {
        return value.value().to_string();
    }
    let unit = 10u128.pow(value.scale().into());
    let magnitude = value.value().unsigned_abs();
    format!(
        "{}{}.{:0scale$}",
        if value.value() < 0 { "-" } else { "" },
        magnitude / unit,
        magnitude % unit,
    )
}
