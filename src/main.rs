use anyhow::{Context, Result};
use clap::Parser;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::reader::Reader;
use quick_xml::writer::Writer;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "kml2gpx")]
#[command(about = "Convert KML files to GPX format", long_about = None)]
struct Args {
    /// Input KML file path
    #[arg(short, long)]
    input: PathBuf,

    /// Output GPX file path (defaults to input filename with .gpx extension)
    #[arg(short, long)]
    output: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct TrackPoint {
    lat: f64,
    lon: f64,
    ele: f64,
    time: Option<String>,
}

#[derive(Debug, Clone)]
struct Waypoint {
    name: String,
    lat: f64,
    lon: f64,
    ele: f64,
    description: Option<String>,
}

#[derive(Debug, Default)]
struct KmlData {
    name: Option<String>,
    waypoints: Vec<Waypoint>,
    track_name: Option<String>,
    track_points: Vec<TrackPoint>,
}

fn parse_kml(path: &PathBuf) -> Result<KmlData> {
    let file = File::open(path).context("Failed to open KML file")?;
    let reader = BufReader::new(file);
    let mut xml_reader = Reader::from_reader(reader);
    xml_reader.config_mut().trim_text(true);

    let mut data = KmlData::default();
    let mut buf = Vec::new();

    // State tracking
    let mut in_placemark = false;
    let mut in_gx_track = false;
    let mut in_point = false;
    let mut current_tag = String::new();
    let mut current_name = String::new();
    let mut current_description = String::new();
    let mut current_coordinates = String::new();

    // Collect timestamps and coords separately for gx:Track
    let mut timestamps: Vec<String> = Vec::new();
    let mut coords: Vec<(f64, f64, f64)> = Vec::new();

    loop {
        match xml_reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let tag_name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                current_tag = tag_name.clone();

                match tag_name.as_str() {
                    "Placemark" => {
                        in_placemark = true;
                        current_name.clear();
                        current_description.clear();
                        current_coordinates.clear();
                    }
                    "gx:Track" => {
                        in_gx_track = true;
                        timestamps.clear();
                        coords.clear();
                    }
                    "Point" => {
                        in_point = true;
                    }
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => {
                let tag_name = String::from_utf8_lossy(e.name().as_ref()).to_string();

                match tag_name.as_str() {
                    "Placemark" => {
                        // If we have a Point with coordinates, it's a waypoint
                        if !current_coordinates.is_empty() && !in_gx_track {
                            if let Some(wp) = parse_waypoint(
                                &current_name,
                                &current_coordinates,
                                &current_description,
                            ) {
                                data.waypoints.push(wp);
                            }
                        }
                        in_placemark = false;
                        in_point = false;
                    }
                    "gx:Track" => {
                        // Pair timestamps with coordinates
                        data.track_name = Some(current_name.clone());
                        let min_len = timestamps.len().min(coords.len());
                        for i in 0..min_len {
                            data.track_points.push(TrackPoint {
                                lat: coords[i].1,
                                lon: coords[i].0,
                                ele: coords[i].2,
                                time: Some(timestamps[i].clone()),
                            });
                        }
                        // If there are extra coords without timestamps
                        for i in min_len..coords.len() {
                            data.track_points.push(TrackPoint {
                                lat: coords[i].1,
                                lon: coords[i].0,
                                ele: coords[i].2,
                                time: None,
                            });
                        }
                        in_gx_track = false;
                    }
                    "Point" => {
                        in_point = false;
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(ref e)) => {
                let text = e.unescape().unwrap_or_default().to_string();

                match current_tag.as_str() {
                    "name" => {
                        if in_placemark {
                            current_name = text;
                        } else if data.name.is_none() {
                            data.name = Some(text);
                        }
                    }
                    "description" => {
                        if in_placemark {
                            current_description = text;
                        }
                    }
                    "coordinates" => {
                        if in_point {
                            current_coordinates = text;
                        }
                    }
                    "when" => {
                        if in_gx_track {
                            timestamps.push(text);
                        }
                    }
                    "gx:coord" => {
                        if in_gx_track {
                            if let Some(coord) = parse_gx_coord(&text) {
                                coords.push(coord);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::CData(ref e)) => {
                // Handle CDATA sections (often used for descriptions)
                if current_tag == "description" && in_placemark {
                    current_description = String::from_utf8_lossy(e.as_ref()).to_string();
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML parsing error: {}", e)),
            _ => {}
        }
        buf.clear();
    }

    Ok(data)
}

fn parse_waypoint(name: &str, coordinates: &str, description: &str) -> Option<Waypoint> {
    // KML coordinates: lon,lat,ele
    let parts: Vec<&str> = coordinates.trim().split(',').collect();
    if parts.len() >= 2 {
        let lon: f64 = parts[0].parse().ok()?;
        let lat: f64 = parts[1].parse().ok()?;
        let ele: f64 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);

        Some(Waypoint {
            name: name.to_string(),
            lat,
            lon,
            ele,
            description: if description.is_empty() {
                None
            } else {
                Some(description.to_string())
            },
        })
    } else {
        None
    }
}

fn parse_gx_coord(text: &str) -> Option<(f64, f64, f64)> {
    // gx:coord format: "lon lat ele" (space-separated)
    let parts: Vec<&str> = text.trim().split_whitespace().collect();
    if parts.len() >= 2 {
        let lon: f64 = parts[0].parse().ok()?;
        let lat: f64 = parts[1].parse().ok()?;
        let ele: f64 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
        Some((lon, lat, ele))
    } else {
        None
    }
}

fn write_gpx(data: &KmlData, output_path: &PathBuf) -> Result<()> {
    let file = File::create(output_path).context("Failed to create output GPX file")?;
    let mut writer = Writer::new_with_indent(BufWriter::new(file), b' ', 2);

    // XML declaration
    writer.write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;
    writer.write_event(Event::Text(BytesText::new("\n")))?;

    // GPX root element
    let mut gpx = BytesStart::new("gpx");
    gpx.push_attribute(("version", "1.1"));
    gpx.push_attribute(("creator", "kml2gpx"));
    gpx.push_attribute(("xmlns", "http://www.topografix.com/GPX/1/1"));
    gpx.push_attribute((
        "xmlns:xsi",
        "http://www.w3.org/2001/XMLSchema-instance",
    ));
    gpx.push_attribute((
        "xsi:schemaLocation",
        "http://www.topografix.com/GPX/1/1 http://www.topografix.com/GPX/1/1/gpx.xsd",
    ));
    writer.write_event(Event::Start(gpx))?;

    // Metadata
    if let Some(ref name) = data.name {
        writer.write_event(Event::Start(BytesStart::new("metadata")))?;
        writer.write_event(Event::Start(BytesStart::new("name")))?;
        writer.write_event(Event::Text(BytesText::new(name)))?;
        writer.write_event(Event::End(BytesEnd::new("name")))?;
        writer.write_event(Event::End(BytesEnd::new("metadata")))?;
    }

    // Waypoints
    for wp in &data.waypoints {
        let mut wpt = BytesStart::new("wpt");
        wpt.push_attribute(("lat", wp.lat.to_string().as_str()));
        wpt.push_attribute(("lon", wp.lon.to_string().as_str()));
        writer.write_event(Event::Start(wpt))?;

        // Elevation
        writer.write_event(Event::Start(BytesStart::new("ele")))?;
        writer.write_event(Event::Text(BytesText::new(&wp.ele.to_string())))?;
        writer.write_event(Event::End(BytesEnd::new("ele")))?;

        // Name
        writer.write_event(Event::Start(BytesStart::new("name")))?;
        writer.write_event(Event::Text(BytesText::new(&wp.name)))?;
        writer.write_event(Event::End(BytesEnd::new("name")))?;

        // Description
        if let Some(ref desc) = wp.description {
            writer.write_event(Event::Start(BytesStart::new("desc")))?;
            writer.write_event(Event::Text(BytesText::new(desc)))?;
            writer.write_event(Event::End(BytesEnd::new("desc")))?;
        }

        writer.write_event(Event::End(BytesEnd::new("wpt")))?;
    }

    // Track
    if !data.track_points.is_empty() {
        writer.write_event(Event::Start(BytesStart::new("trk")))?;

        // Track name
        if let Some(ref name) = data.track_name {
            writer.write_event(Event::Start(BytesStart::new("name")))?;
            writer.write_event(Event::Text(BytesText::new(name)))?;
            writer.write_event(Event::End(BytesEnd::new("name")))?;
        }

        // Track segment
        writer.write_event(Event::Start(BytesStart::new("trkseg")))?;

        for pt in &data.track_points {
            let mut trkpt = BytesStart::new("trkpt");
            trkpt.push_attribute(("lat", pt.lat.to_string().as_str()));
            trkpt.push_attribute(("lon", pt.lon.to_string().as_str()));
            writer.write_event(Event::Start(trkpt))?;

            // Elevation
            writer.write_event(Event::Start(BytesStart::new("ele")))?;
            writer.write_event(Event::Text(BytesText::new(&pt.ele.to_string())))?;
            writer.write_event(Event::End(BytesEnd::new("ele")))?;

            // Time
            if let Some(ref time) = pt.time {
                writer.write_event(Event::Start(BytesStart::new("time")))?;
                writer.write_event(Event::Text(BytesText::new(time)))?;
                writer.write_event(Event::End(BytesEnd::new("time")))?;
            }

            writer.write_event(Event::End(BytesEnd::new("trkpt")))?;
        }

        writer.write_event(Event::End(BytesEnd::new("trkseg")))?;
        writer.write_event(Event::End(BytesEnd::new("trk")))?;
    }

    writer.write_event(Event::End(BytesEnd::new("gpx")))?;

    // Flush the writer
    writer.into_inner().flush()?;

    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();

    // Determine output path
    let output_path = args.output.unwrap_or_else(|| {
        let mut path = args.input.clone();
        path.set_extension("gpx");
        path
    });

    println!("📂 Reading KML: {}", args.input.display());

    let data = parse_kml(&args.input)?;

    println!("   Found {} waypoints", data.waypoints.len());
    println!("   Found {} track points", data.track_points.len());
    if let Some(ref name) = data.name {
        println!("   Document name: {}", name);
    }

    println!("💾 Writing GPX: {}", output_path.display());
    write_gpx(&data, &output_path)?;

    println!("✅ Conversion complete!");

    Ok(())
}
