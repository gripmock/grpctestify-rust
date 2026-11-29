fn on_bench_chart(report, samples) {
    let values = [];
    for sample in samples {
        values.push(sample.response_payload_bytes);
    }
    [#{
        label: "Response payload total",
        units: "bytes / interval",
        values: values
    }]
}
