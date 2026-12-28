// Sleeps until the button at GPIO0 is pressed: lightly, then until somebody writes to UART0 or 50 ms are over, then deeply.
#include <driver/uart.h>

RTC_DATA_ATTR int starts = 0;

void say(const char *what, int64_t since) {
  Serial.printf("%s after %lld ms, cause %d\n", what, (esp_timer_get_time() - since) / 1000, (int)esp_sleep_get_wakeup_cause());
  Serial.flush();
}

void released() {
  while (!digitalRead(0)) delay(1);
}

void setup() {
  Serial.begin(115200);
  pinMode(0, INPUT_PULLUP);
  Serial.printf("\nstart %d, reset %d, cause %d\n", ++starts, (int)esp_reset_reason(), (int)esp_sleep_get_wakeup_cause());
  if (starts > 1) return;
  released();
  int64_t since = esp_timer_get_time();
  gpio_wakeup_enable(GPIO_NUM_0, GPIO_INTR_LOW_LEVEL);
  esp_sleep_enable_gpio_wakeup();
  Serial.flush();
  esp_light_sleep_start();
  say("button", since);
  gpio_wakeup_disable(GPIO_NUM_0);
  esp_sleep_disable_wakeup_source(ESP_SLEEP_WAKEUP_ALL);
  released();
  uart_set_wakeup_threshold(UART_NUM_0, 3);
  esp_sleep_enable_uart_wakeup(UART_NUM_0);
  esp_sleep_enable_timer_wakeup(50000);
  since = esp_timer_get_time();
  esp_light_sleep_start();
  say("clock", since);
  esp_sleep_disable_wakeup_source(ESP_SLEEP_WAKEUP_ALL);
  esp_sleep_enable_gpio_wakeup_on_hp_periph_powerdown(1, ESP_GPIO_WAKEUP_GPIO_LOW);
  esp_deep_sleep_start();
}

void loop() {
  delay(1000);
}
