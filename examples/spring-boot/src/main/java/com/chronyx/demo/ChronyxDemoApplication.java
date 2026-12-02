package com.chronyx.demo;

import org.slf4j.Logger;
import org.slf4j.LoggerFactory;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;
import org.springframework.http.MediaType;
import org.springframework.scheduling.annotation.EnableScheduling;
import org.springframework.scheduling.annotation.Scheduled;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.RestController;
import org.springframework.web.client.RestClient;

import java.util.Map;
import java.util.concurrent.ThreadLocalRandom;

@SpringBootApplication
@EnableScheduling
@RestController
public class ChronyxDemoApplication {

    private static final Logger log = LoggerFactory.getLogger(ChronyxDemoApplication.class);

    private final RestClient chronyx;
    private final String bucket;

    public ChronyxDemoApplication(
            @Value("${chronyx.url}") String url,
            @Value("${chronyx.bucket}") String bucket,
            @Value("${chronyx.token:}") String token
    ) {
        this.bucket = bucket;
        RestClient.Builder builder = RestClient.builder().baseUrl(url);
        if (token != null && !token.isBlank()) {
            builder.defaultHeader("Authorization", "Token " + token);
        }
        this.chronyx = builder.build();
    }

    public static void main(String[] args) {
        SpringApplication.run(ChronyxDemoApplication.class, args);
    }

    @Scheduled(fixedRate = 5000)
    public void emitSampleMetric() {
        double amount = Math.round(ThreadLocalRandom.current().nextDouble(10.0, 250.0) * 100.0) / 100.0;
        int items = ThreadLocalRandom.current().nextInt(1, 10);
        String region = ThreadLocalRandom.current().nextBoolean() ? "eu-west" : "us-east";
        String line = String.format("demo_orders,region=%s amount=%.2f,items=%di", region, amount, items);

        try {
            chronyx.post()
                    .uri("/api/v2/write?bucket={bucket}&precision=ns", bucket)
                    .contentType(MediaType.TEXT_PLAIN)
                    .body(line)
                    .retrieve()
                    .toBodilessEntity();
            log.info("Wrote point to Chronyx: {}", line);
        } catch (Exception e) {
            log.warn("Failed to write to Chronyx: {}", e.getMessage());
        }
    }

    @GetMapping("/api/orders/summary")
    public Map<?, ?> queryOrdersSummary() {
        String sql = "SELECT time_bucket('1m', time) AS bucket, region, count(amount) AS orders, mean(amount) AS avg_amount FROM demo_orders GROUP BY bucket, region";
        return chronyx.post()
                .uri("/api/v2/query")
                .contentType(MediaType.APPLICATION_JSON)
                .body(Map.of("bucket", bucket, "query", sql))
                .retrieve()
                .body(Map.class);
    }
}
