fn main() {
    std::process::exit(henia_sandbox::main(std::env::args_os().skip(1).collect()));
}
