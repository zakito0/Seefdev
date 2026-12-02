use std::env;

fn main() -> anyhow::Result<()> {
    let args = seef_app::parse_cli_args(env::args_os())?;
    seef_app::run(args)
}
