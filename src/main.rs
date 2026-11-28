#[tokio::main]
async fn main() {
    std::process::exit(fastgpu::run().await);
}
