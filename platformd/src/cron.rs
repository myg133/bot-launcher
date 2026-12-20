use chrono::{DateTime, Datelike, Duration, Local, Timelike, Utc};

#[derive(Clone, Debug)]
pub struct CronSchedule {
    minutes: Vec<u32>,
    hours: Vec<u32>,
    days: Vec<u32>,
    months: Vec<u32>,
    weekdays: Vec<u32>,
    dom_any: bool,
    dow_any: bool,
}

fn parse_field(field: &str, min: u32, max: u32, name: &str) -> Result<Vec<u32>, String> {
    let mut values = Vec::new();
    for part in field.split(',') {
        if part.is_empty() {
            return Err(format!("{name} 字段格式错误: {field}"));
        }
        let (base, step) = match part.split_once('/') {
            Some((base, step)) => {
                let step: u32 = step
                    .parse()
                    .map_err(|_| format!("{name} 步长无效: {part}"))?;
                if step == 0 {
                    return Err(format!("{name} 步长不能为 0"));
                }
                (base, Some(step))
            }
            None => (part, None),
        };
        let (start, end) = if base == "*" {
            (min, max)
        } else if let Some((start, end)) = base.split_once('-') {
            let start: u32 = start
                .parse()
                .map_err(|_| format!("{name} 取值无效: {base}"))?;
            let end: u32 = end
                .parse()
                .map_err(|_| format!("{name} 取值无效: {base}"))?;
            (start, end)
        } else {
            let value: u32 = base
                .parse()
                .map_err(|_| format!("{name} 取值无效: {base}"))?;
            match step {
                Some(_) => (value, max),
                None => (value, value),
            }
        };
        if start < min || end > max || start > end {
            return Err(format!(
                "{name} 超出范围（{min}-{max}）: {part}"
            ));
        }
        let step = step.unwrap_or(1);
        let mut value = start;
        while value <= end {
            values.push(value);
            match value.checked_add(step) {
                Some(next) => value = next,
                None => break,
            }
        }
    }
    values.sort_unstable();
    values.dedup();
    Ok(values)
}

impl CronSchedule {
    pub fn parse(expr: &str) -> Result<Self, String> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return Err("cron 表达式需要 5 段：分 时 日 月 周".into());
        }
        let minutes = parse_field(fields[0], 0, 59, "分钟")?;
        let hours = parse_field(fields[1], 0, 23, "小时")?;
        let days = parse_field(fields[2], 1, 31, "日")?;
        let months = parse_field(fields[3], 1, 12, "月")?;
        let weekdays_raw = parse_field(fields[4], 0, 7, "星期")?;
        let weekdays: Vec<u32> = weekdays_raw
            .into_iter()
            .map(|day| if day == 7 { 0 } else { day })
            .collect();
        Ok(Self {
            minutes,
            hours,
            days,
            months,
            weekdays,
            dom_any: fields[2].trim() == "*",
            dow_any: fields[4].trim() == "*",
        })
    }

    fn matches<Tz: chrono::TimeZone>(&self, dt: &DateTime<Tz>) -> bool {
        if !self.minutes.contains(&dt.minute())
            || !self.hours.contains(&dt.hour())
            || !self.months.contains(&dt.month())
        {
            return false;
        }
        let dom = self.days.contains(&dt.day());
        let dow = self
            .weekdays
            .contains(&dt.weekday().num_days_from_sunday());
        match (self.dom_any, self.dow_any) {
            (true, true) => true,
            (true, false) => dow,
            (false, true) => dom,
            (false, false) => dom || dow,
        }
    }

    pub fn next_after_offset(&self, after: DateTime<Utc>, offset_seconds: i32) -> Option<DateTime<Utc>> {
        let offset = chrono::FixedOffset::east_opt(offset_seconds)?;
        let base = after.with_timezone(&offset).with_second(0)?.with_nanosecond(0)?;
        let mut candidate = base + Duration::minutes(1);
        let limit = 366 * 24 * 60 * 4 + 24 * 60;
        for _ in 0..limit {
            if self.matches(&candidate) {
                return Some(candidate.with_timezone(&Utc));
            }
            candidate += Duration::minutes(1);
        }
        None
    }

    pub fn next_after_local(&self, after: DateTime<Local>) -> Option<DateTime<Local>> {
        let base = after.with_second(0)?.with_nanosecond(0)?;
        let mut candidate = base + Duration::minutes(1);
        // Upper bound: 4 years (covers leap-day schedules).
        let limit = 366 * 24 * 60 * 4 + 24 * 60;
        for _ in 0..limit {
            if self.matches(&candidate) {
                return Some(candidate);
            }
            candidate += Duration::minutes(1);
        }
        None
    }

    pub fn next_after_utc(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.next_after_local(after.with_timezone(&Local))
            .map(|dt| dt.with_timezone(&Utc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_five_fields() {
        assert!(CronSchedule::parse("* * * * *").is_ok());
        assert!(CronSchedule::parse("*/5 9-17 * * 1-5").is_ok());
        assert!(CronSchedule::parse("* * * *").is_err());
        assert!(CronSchedule::parse("61 * * * *").is_err());
    }

    #[test]
    fn finds_next_minute() {
        let cron = CronSchedule::parse("*/15 * * * *").unwrap();
        let after = Local::now().with_second(0).unwrap();
        let next = cron.next_after_local(after).unwrap();
        assert_eq!(next.second(), 0);
        assert_eq!(next.minute() % 15, 0);
        assert!(next > after);
    }
}
