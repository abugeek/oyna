fn main() {
    let hosts = oyna_bonjour_discovery::scan_oyna_hosts(3000);
    for host in &hosts {
        println!("{} {}:{}", host.name, host.port, host.paired);
    }
    println!("total {}", hosts.len());
}
