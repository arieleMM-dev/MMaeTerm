use mmaeterm_core::usage::{self, Period, Report, Tokens, metric};
use std::error::Error;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

const HELP: &str = "mmaeterm usage [--source RUTA | --codex-local] [--days 7|30|90|all | --from AAAA-MM-DD --until AAAA-MM-DD] [--json | --csv]\n\
mmaeterm usage source set RUTA|--codex-local\n\
mmaeterm usage source show|clear\n\
mmaeterm ui usage";

pub fn command(args: &[OsString]) -> Result<i32, Box<dyn Error>> {
    if args == ["--help"] {
        println!("{HELP}");
        return Ok(0);
    }
    if let Some((verb, rest)) = args.split_first()
        && verb == "source"
    {
        match rest {
            [action] if action == "show" => match usage::configured_source()? {
                Some(path) => println!("{}", path.display()),
                None => println!("Sin fuente de consumo configurada."),
            },
            [action] if action == "clear" => {
                usage::clear_source()?;
                println!("Selección de fuente eliminada.");
            }
            [action, path] if action == "set" => {
                let source = if path == "--codex-local" {
                    usage::default_source()?
                } else {
                    PathBuf::from(path)
                };
                usage::use_source(&source)?;
                println!("Fuente guardada para consultas de consumo bajo demanda.");
            }
            _ => return Err(HELP.into()),
        }
        return Ok(0);
    }
    let (mut source, mut period, mut from, mut until) = (None, None, None, None);
    let (mut json, mut csv) = (false, false);
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--source") if source.is_none() => {
                source = Some(PathBuf::from(
                    args.next().filter(|value| !value.is_empty()).ok_or(HELP)?,
                ))
            }
            Some("--codex-local") if source.is_none() => source = Some(usage::default_source()?),
            Some("--days") if period.is_none() => {
                period = Some(match args.next().and_then(|value| value.to_str()) {
                    Some("7") => Period::Days(7),
                    Some("30") => Period::Days(30),
                    Some("90") => Period::Days(90),
                    Some("all") => Period::All,
                    _ => return Err(HELP.into()),
                })
            }
            Some("--from") if from.is_none() => {
                from = Some(
                    args.next()
                        .and_then(|value| value.to_str())
                        .ok_or(HELP)?
                        .to_owned(),
                )
            }
            Some("--until") if until.is_none() => {
                until = Some(
                    args.next()
                        .and_then(|value| value.to_str())
                        .ok_or(HELP)?
                        .to_owned(),
                )
            }
            Some("--json") if !json && !csv => json = true,
            Some("--csv") if !json && !csv => csv = true,
            _ => return Err(HELP.into()),
        }
    }
    if from.is_some() || until.is_some() {
        if period.is_some() {
            return Err("Elige --days o un rango de fechas.".into());
        }
        period = Some(Period::Range { from, until });
    }
    let report = usage::report(source.as_deref(), &period.unwrap_or_default())?;
    let mut out = io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(&mut out, &report)?;
        writeln!(out)?;
    } else if csv {
        write_csv(&mut out, &report)?;
    } else {
        writeln!(out, "Consumo · Codex · {} UTC", report.period)?;
        for line in lines(&report) {
            writeln!(out, "{line}")?;
        }
    }
    Ok(0)
}

pub fn lines(report: &Report) -> Vec<String> {
    let mut rows = report.notes();
    if report.status == "unconfigured" {
        return rows;
    }
    rows.push(report.totals.line());
    rows.push(format!(
        "{} razonamiento · {} total",
        metric(report.totals.reasoning),
        metric(report.totals.total)
    ));
    rows.push(format!(
        "{} hilos con uso · {} registros · {} archivos",
        report.coverage.threads, report.coverage.events, report.coverage.files
    ));
    rows.push("Modalidad de pago N/D · gasto facturado N/D".into());
    if !report.groups.is_empty() {
        rows.push("PROVEEDOR · MODELO DEL CONTEXTO · NIVEL".into());
        rows.extend(report.groups.iter().map(|group| {
            format!(
                "{} · {} · {}   {} total",
                group.provider.as_deref().unwrap_or("N/D"),
                group.model.as_deref().unwrap_or("N/D"),
                group.effort.as_deref().unwrap_or("N/D"),
                metric(group.tokens.total)
            )
        }));
    }
    if !report.days.is_empty() {
        rows.push("DÍAS CON USO (HASTA 14) · CACHÉ INCLUIDA EN ENTRADA".into());
        rows.extend(
            report
                .daily_chart()
                .into_iter()
                .map(|(day, chart)| format!("{day}  {chart}")),
        );
    }
    rows
}

fn token_fields(tokens: Tokens) -> String {
    [
        tokens.input,
        tokens.cached,
        tokens.output,
        tokens.reasoning,
        tokens.total,
    ]
    .into_iter()
    .map(metric)
    .collect::<Vec<_>>()
    .join(",")
}

fn write_csv(out: &mut impl Write, report: &Report) -> io::Result<()> {
    writeln!(
        out,
        "row,utc_day,provider,model,reasoning_effort,source,quality,read_at_utc,billing,billed_cost,input_tokens,cached_input_tokens,output_tokens,reasoning_output_tokens,total_tokens"
    )?;
    if report.status == "unconfigured" {
        return Ok(());
    }
    let provenance = format!(
        "codex_rollout,observed_local,{},N/D,N/D",
        report.read_at_utc
    );
    writeln!(
        out,
        "total,,,,,{provenance},{}",
        token_fields(report.totals)
    )?;
    for group in &report.groups {
        writeln!(
            out,
            "model,,{},{},{},{provenance},{}",
            group.provider.as_deref().unwrap_or("N/D"),
            group.model.as_deref().unwrap_or("N/D"),
            group.effort.as_deref().unwrap_or("N/D"),
            token_fields(group.tokens)
        )?;
    }
    for day in &report.days {
        writeln!(
            out,
            "day,{},,,,{provenance},{}",
            day.date,
            token_fields(day.tokens)
        )?;
    }
    Ok(())
}
