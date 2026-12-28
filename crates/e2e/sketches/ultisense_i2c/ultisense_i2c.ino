// Ultisense: motion sensor, display, port expander and the BOOT button, each with the library people use for it.
#include <Adafruit_MCP23X17.h>
#include <Adafruit_SSD1306.h>
#include <ICM45605.h>
#include <Wire.h>

const int SDA_PIN = 8, SCL_PIN = 9, IMU_INT = 17, EXPANDER_INT_A = 1, BOOT_BUTTON = 0;

Adafruit_SSD1306 display(128, 64, &Wire, -1);
Adafruit_MCP23X17 expander;
ICM456xx imu(Wire, 0);  // SDO at ground: address 0x68
volatile uint32_t blocks = 0, changes = 0;

void IRAM_ATTR onBlock() { blocks++; }
void IRAM_ATTR onChange() { changes++; }

void setup() {
  Serial.begin(115200);
  pinMode(BOOT_BUTTON, INPUT_PULLUP);
  Wire.begin(SDA_PIN, SCL_PIN, 400000);
  Serial.printf("display %d\n", display.begin(SSD1306_SWITCHCAPVCC, 0x3C));
  Serial.printf("expander %d\n", expander.begin_I2C(0x20));
  Serial.printf("imu %d\n", imu.begin());
  imu.enableFifoInterrupt(IMU_INT, onBlock, 10);  // every ten samples, so ten times per second
  imu.startAccel(100, 16);
  imu.startGyro(100, 2000);

  // a row of LEDs could be at port A, buttons at port B
  for (int pin = 0; pin < 8; pin++) expander.pinMode(pin, OUTPUT);
  for (int pin = 8; pin < 16; pin++) {
    expander.pinMode(pin, INPUT_PULLUP);
    expander.setupInterruptPin(pin, CHANGE);
  }
  expander.setupInterrupts(true, false, LOW);
  pinMode(EXPANDER_INT_A, INPUT_PULLUP);
  attachInterrupt(EXPANDER_INT_A, onChange, FALLING);

  display.clearDisplay();
  display.drawRect(0, 0, 128, 64, SSD1306_WHITE);
  display.fillRect(8, 40, 16, 16, SSD1306_WHITE);
  display.setTextColor(SSD1306_WHITE);
  display.setCursor(8, 8);
  display.print("HELLO");
  display.display();
}

void loop() {
  static uint8_t walking = 0;
  static uint32_t taken = 0;
  static inv_imu_fifo_data_t block;
  for (int i = 0; i < 20; i++, delay(5)) {
    if (blocks == taken) continue;
    taken = blocks;
    for (int sample = 0; sample < 10; sample++) imu.getDataFromFifo(block);
  }
  expander.writeGPIOA(1 << walking);
  inv_imu_sensor_data_t data;
  imu.getDataFromRegisters(data);
  auto g = [&](int axis) { return data.accel_data[axis] * 16.0 / 32768; };
  auto dps = [&](int axis) { return data.gyro_data[axis] * 2000.0 / 32768; };
  Serial.printf("accel %.2f %.2f %.2f gyro %.1f %.1f %.1f\n", g(0), g(1), g(2), dps(0), dps(1), dps(2));
  Serial.printf("fifo z %.2f blocks %lu at %lu ms\n", block.byte_16.accel_data[2] * 16.0 / 32768, taken, millis());
  Serial.printf("changes %lu port B %02X port A %02X boot %d\n", changes, expander.readGPIOB(), 1 << walking,
                digitalRead(BOOT_BUTTON));
  walking = (walking + 1) % 8;
}
